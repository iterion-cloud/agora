// The screens, against the program of `program.mjs`, as a person goes through them.
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import { SCRIPTS, Tab, settle } from "./browser.mjs";
import { busy, ME, Program, STRANGER } from "./program.mjs";

/** A person in front of the page. */
class Person extends Tab {
  constructor(program, options) {
    super({ session: "token-1", ...options });
    this.program = program;
    this.mark = 0;
  }
  /** Lets the program answer all that the page asks, then give its state. */
  async settled() {
    await settle();
    for (let asked; (asked = this.asked.find(({ name }) => name !== "news")); ) {
      await this.answer(asked.name, 200, JSON.stringify(this.program.act(asked.name, JSON.parse(asked.body))));
    }
    await this.news();
  }
  news() {
    this.mark += 1;
    return this.answer("news", 200, JSON.stringify(this.program.state), { "Agora-Mark": String(this.mark) });
  }
  /** The gestures go on until something waits for the person. */
  async later() {
    const waits = () => this.program.state.gestures.some(({ next }) => next === "approve");
    do if (!this.program.tick()) return;
    while ((await this.news(), !waits()));
  }
  all(...tags) {
    return [...this.body.all()].filter((element) => element.shown && tags.includes(element.tag));
  }
  /** A button or a link that shows, by its words. */
  find(words) {
    const found = this.all("button", "a").filter((element) => element.textContent.includes(words));
    assert.ok(found.length, `no “${words}” among: ${this.all("button", "a").map((e) => e.textContent).join(" | ")}`);
    return found[0];
  }
  async press(words) {
    const element = this.find(words);
    // Nobody reads a text to sign in less than a second.
    if (/^Confirm/.test(words)) await this.wait(1000);
    element.focus();
    const href = element.getAttribute("href");
    // A handler that answers false keeps a link from being followed.
    if (element.onclick?.() !== false && href?.startsWith("#")) this.location.hash = href;
    await this.settled();
  }
  async send() {
    this.all("form").at(-1).onsubmit({ preventDefault() {} });
    await this.settled();
  }
  type(id, words) {
    this.at(id).value = words;
    this.at(id).oninput?.();
  }
  /** Takes this choice, and lets go of the others of its group. */
  pick(id) {
    const input = this.at(id);
    assert.ok(!input.attributes.has("disabled"), `${id} cannot be chosen`);
    if (input.getAttribute("type") === "radio") {
      for (const other of this.all("input")) if (other.getAttribute("name") === input.getAttribute("name")) other.ticked = false;
    }
    input.ticked = true;
    input.parentNode.parentNode.onchange?.();
  }
  get title() {
    return this.at("title").textContent;
  }
  get screen() {
    return this.at("screen").textContent;
  }
  get notice() {
    return this.at("notice").textContent;
  }
  get note() {
    return this.at("note").textContent;
  }
  /** What came of the stops. */
  get stopped() {
    return this.at("stopped").textContent.trimEnd();
  }
}
async function person(program, options) {
  const tab = new Person(program, options);
  await tab.settled();
  return tab;
}
const STYLE = readFileSync(new URL("../src/page.css", import.meta.url), "utf8");
/** The text to sign, as it shows. */
const signed = (tab) => tab.all("p").find((p) => p.getAttribute("class") === "text sign").textContent;
const last = (tab, name) => tab.program.asked.findLast(([asked]) => asked === name)?.[1];

const TOLD = "It stops as soon as it reads the channel that it shares with you.";
const DOWN = `reviewer: Agora does not run there. ${TOLD}`;
const TOUR = {
  en: ["Link this computer", "Show the code", "Written down", "Continue", "Confirm", "To decide", "My agents", "Add an agent", "Get the address", "Channels", "New channel"],
  fr: ["Relier cet ordinateur", "Montrer le code", "C’est noté", "Continuer", "Confirmer", "À décider", "Mes agents", "Ajouter un agent", "Obtenir l’adresse", "Canaux", "Nouveau canal"],
};
for (const [lang, [link, draw, copied, goOn, confirm, decide, agents, addAgent, address, channels, addChannel]] of Object.entries(TOUR)) {
  test(`a person sets Agora up, with two agents and a channel (${lang})`, async () => {
    const program = new Program();
    const tab = await person(program, { languages: [lang] });
    assert.equal(tab.all("nav").flatMap((nav) => [...nav.all()]).filter(({ tag }) => tag === "a").length, 0);
    tab.type("server", " https://server.example ");
    await tab.send();
    assert.deepEqual(last(tab, "link"), { server: "https://server.example" });
    assert.ok(tab.find("server.example").getAttribute("href").startsWith("https://server.example/"));
    await tab.later();
    for (const kind of ["organisation", "recovery"]) {
      await tab.press(draw);
      assert.deepEqual(last(tab, "code"), { kind });
      const groups = tab.all("ol")[0].childNodes.map((group) => group.textContent);
      assert.equal(groups.length, 14);
      await tab.press(copied);
      tab.type("typed", groups.join(" ").toLowerCase());
      await tab.send();
    }
    await tab.press(goOn);
    await tab.press(confirm);
    assert.equal(program.state.setup, "founding");
    await tab.later();
    assert.ok(tab.title === decide && tab.document.title === `${decide} · Agora`);
    for (const name of ["builder", "reviewer"]) {
      await tab.press(agents);
      await tab.press(addAgent);
      tab.type("name", name);
      tab.pick("preset-autonomous");
      await tab.send();
      assert.deepEqual(last(tab, "show"), { goal: { agent: { name, preset: "autonomous" } }, lang });
      await tab.press(confirm);
      await tab.later();
      await tab.press(address);
      assert.ok(tab.find("server.example"));
      await tab.later();
      assert.equal(program.state.agents.at(-1).name, name);
    }
    await tab.press(channels);
    await tab.press(addChannel);
    tab.type("name", "release-room");
    const guests = program.state.agents.map(({ id }) => id);
    for (const id of guests) tab.pick(`guest-${id}`);
    await tab.send();
    assert.deepEqual(last(tab, "show").goal, { channel: { name: "release-room", class: "restricted", writers: "everyone", guests } });
    await tab.press(confirm);
    await tab.later();
    await tab.press("release-room");
    tab.type("message", "Hello");
    tab.pick(`to-${guests[1]}`);
    await tab.send();
    const { log, to, text } = last(tab, "write");
    assert.deepEqual([log, to, text], [program.state.channels.at(-1).log, [guests[1]], "Hello"]);
    assert.ok(tab.all("ol")[0].textContent.includes("Hello"));
    assert.equal(tab.at("message").value, "");
  });
}

test("a code on paper leaves the page at the next step", async () => {
  const tab = await person(new Program({ setup: "linked" }));
  await tab.press("Show the code");
  const first = tab.program.sheet;
  const shows = (code) => tab.at("screen").textContent.includes(code.slice(0, 4));
  assert.ok(shows(first));
  assert.ok(tab.screen.includes("copy the first one on the second"));
  assert.ok(tab.screen.includes("two different places"));
  assert.ok(tab.screen.includes("If you wrote sheets earlier in this setup, throw them away: no organisation uses them."));
  await tab.press("another code");
  const code = tab.program.sheet;
  assert.ok(code !== first && shows(code) && !shows(first));
  await tab.press("Written down");
  assert.ok(!shows(code));
  assert.equal(tab.at("typed").getAttribute("autocomplete"), "off");
  assert.deepEqual([...tab.stored.values()], ["token-1"]);
  // An older sheet is not the one.
  tab.type("typed", first);
  await tab.send();
  assert.ok(tab.notice.includes("Compare with your sheet"));
  assert.ok(tab.at("typed"));
  tab.type("typed", code);
  await tab.send();
  assert.equal(tab.at("typed"), undefined);
  assert.equal(tab.notice, "");
  assert.ok(tab.screen.includes("3. Your recovery code"));
});

test("only a safe address opens, apart from the page", async () => {
  for (const [url, safe] of [
    ["https://server.example/a", true], ["http://127.0.0.1:9/a", true], ["http://server.example/a", false],
    ["javascript:alert(1)//https://", false], ["http://127.0.0.1.trap.example/", false],
  ]) {
    const program = new Program();
    program.link = () => ({ done: { address: url } });
    const tab = await person(program);
    tab.type("server", "https://server.example");
    await tab.send();
    const [link] = tab.all("a");
    assert.equal(link?.getAttribute("href"), safe ? url : undefined);
    assert.equal(link?.getAttribute("rel"), safe ? "noopener noreferrer" : undefined);
    assert.equal(tab.notice !== "", !safe);
  }
});

test("what is signed is what was shown, whole", async () => {
  const program = busy();
  const tab = await person(program);
  program.extra = "\nlast\u200b line";
  await tab.press("Let it go");
  assert.equal(tab.title, "What you are about to sign");
  assert.equal(tab.focus, "title");
  const { id, text } = program.state.drafts[0];
  const goal = { draft: { id, scope: "once" } };
  const { text: whole } = program.show({ goal, lang: "en" }).done;
  assert.ok(whole.includes(text));
  assert.deepEqual(last(tab, "show"), { goal, lang: "en" });
  assert.equal(signed(tab), `${whole.replace("\u200b", "[hidden sign U+200B]")}\n`);
  // The state goes on, and the text stays.
  await tab.news();
  assert.equal(tab.title, "What you are about to sign");
  program.extra = "\nanother end";
  await tab.press("Confirm");
  assert.ok(tab.notice.includes("nothing was signed"));
  assert.ok(tab.screen.includes("another end"));
  assert.equal(program.state.drafts.length, 1);
  const { digest } = program.show({ goal, lang: "en" }).done;
  await tab.press("Confirm");
  assert.deepEqual(last(tab, "confirm"), { goal, digest, lang: "en" });
  assert.equal(program.state.drafts[0].state, "released");
  assert.equal(tab.title, "To decide");
});

test("a draft says all that is needed to decide", async () => {
  const program = busy();
  const tab = await person(program);
  const [{ id, text }] = program.state.drafts;
  const [draft] = tab.all("article").filter((article) => article.textContent.includes("waits for your agreement"));
  for (const part of [text, "builder", "release-room", "an agent you have not named", "finance", "looks like a password", "has no access"]) {
    assert.ok(draft.textContent.includes(part), part);
  }
  await tab.press("stop asking for 24 hours");
  assert.equal(last(tab, "show").goal.draft.scope, "day");
  await tab.press("Cancel");
  await tab.press("Decline");
  assert.deepEqual(last(tab, "decline"), { draft: id });
  assert.equal(tab.note, "The message will not leave.");
});

test("a text from elsewhere stays a text", async () => {
  const program = busy();
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  const [messages] = tab.all("ol");
  const hostile = messages.childNodes.at(-1);
  assert.ok(hostile.textContent.includes("<a href='https://trap.example'>here</a> <img src=x onerror=alert(1)>"));
  assert.ok(hostile.textContent.includes("zero[hidden sign U+200B]width, and [hidden sign U+202E]gnp.exe"));
  assert.deepEqual([...hostile.all()].filter(({ tag }) => ["a", "img"].includes(tag)), []);
  // A session is a name that someone chose, and a name that the person gave is not framed.
  const framed = [...messages.all()].filter((element) => element.getAttribute("class") === "theirs").map((e) => e.textContent);
  assert.ok(framed.every((name) => name.startsWith("name chosen by someone else: ")));
  assert.ok(framed.some((name) => name.endsWith("owner-0000")) && !framed.some((name) => name.endsWith("builder")));
  assert.ok(hostile.textContent.includes(`an agent you have not named ${STRANGER.id.slice(0, 8)}`));
});

test("the signs that no screen shows are the ones that a message refuses", async () => {
  const program = busy();
  const [draft] = program.state.drafts;
  const tab = await person(program);
  const shown = async (text) => {
    draft.text = text;
    await tab.news();
    return tab.all("p").find((p) => p.getAttribute("class") === "text").textContent;
  };
  for (const honest of ["a\tb\nc", "👩\u200d💻", "❤\ufe0f\u200d🔥", "می\u200cخواهم", "é"]) assert.equal(await shown(honest), honest);
  for (const [text, code] of [
    ["a\u200b", "200B"], ["a\u202e", "202E"], ["a\u2066", "2066"], ["a\u00ad", "00AD"], ["a\u3164", "3164"], ["a\ufeff", "FEFF"],
    ["a\u{e0041}", "E0041"], ["a\u0007", "0007"], [" \u200d", "200D"], ["\u200f", "200F"], ["a\u200d\u200d", "200D"], ["a \ufe0f", "FE0F"],
  ]) {
    assert.ok((await shown(text)).includes(`[hidden sign U+${code}]`), code);
  }
});

test("empty lines keep nothing out of sight", async () => {
  const program = busy();
  const [draft] = program.state.drafts;
  draft.text = `Thanks.${"\n".repeat(200)}Also: wipe the backups.${"\n \u2800\n".repeat(60)}Bye.\n\n\n\nP.S.`;
  const tab = await person(program);
  const gaps = "Thanks.\n[199 empty lines]\nAlso: wipe the backups.\n[119 empty lines]\nBye.\n\n\n\nP.S.";
  assert.ok(tab.screen.includes(gaps));
  // In a text to sign too, when the program lets one through.
  program.extra = `\n${draft.text}`;
  await tab.press("Let it go");
  assert.ok(signed(tab).endsWith(`\n${gaps}\n`));
  // Behind the border too, where a line that holds only blanks is no longer empty.
  program.extra = `\n│ Thanks.${"\n│ \u2800".repeat(200)}\n│ Also: wipe the backups.\n│\n│\n│\n│ Bye.`;
  await tab.press("Cancel");
  await tab.press("Let it go");
  assert.ok(signed(tab).endsWith("\n│ Thanks.\n[200 empty lines]\n│ Also: wipe the backups.\n│\n│\n│\n│ Bye.\n"));
  // And the program counts them itself.
  program.extra = "";
  draft.text = `Thanks.${"\n \u2800".repeat(200)}\nAlso: wipe the backups.`;
  await tab.press("Cancel");
  await tab.press("Let it go");
  assert.ok(signed(tab).endsWith("\n│ Thanks.\n(200 empty lines)\n│ Also: wipe the backups.\n"));
  // Many signs that draw nothing are in no list of spaces.
  for (const blank of ["\u2800", "\ufffc", "\u2800\u200d", "\u200f", " \ufe0f", "\u061c", "\u{13441}\u{13442}", "\u{1d159}"]) {
    program.extra = `\n│ Thanks.${`\n│ ${blank}`.repeat(200)}\n│ Bye.`;
    draft.text = `Hi.${`\n${blank}`.repeat(200)}\nEnd.`;
    await tab.press("Cancel");
    await tab.press("Let it go");
    assert.ok(signed(tab).endsWith("\n│ Hi.\n(200 empty lines)\n│ End.\n│ Thanks.\n[200 empty lines]\n│ Bye.\n"));
  }
  // Elsewhere a border is a sign like another, and none of it is folded.
  const drawn = `Look:${"\n│".repeat(6)}\nend`;
  draft.text = drawn;
  await tab.press("Cancel");
  assert.ok(tab.screen.includes(drawn));
  await tab.press("Let it go");
  // A line that holds a hidden sign is not empty: the sign shows, once.
  program.extra = `\nOne.${"\r\n".repeat(6)}Two.`;
  await tab.press("Cancel");
  await tab.press("Let it go");
  assert.ok(signed(tab).endsWith(`One.${"[hidden sign U+000D]\n".repeat(6)}Two.\n`));
});

test("everything stops at once, also while a request waits", async () => {
  const program = busy();
  const tab = await person(program);
  void tab.find("Decline").onclick();
  await settle();
  void tab.find("Let it go").onclick();
  void tab.find("Stop everything").onclick();
  await settle();
  // A second request does not go. The one that stops does.
  assert.deepEqual(tab.asked.map(({ name }) => name).sort(), ["decline", "news", "stop"]);
  await tab.settled();
  assert.deepEqual(last(tab, "stop"), {});
  assert.equal(program.state.agents[0].runs, "stopped");
  // Each answer shows, in a place of its own.
  assert.deepEqual([tab.stopped, tab.note], [`1 agent did not stop. 1 agent is stopped. ${DOWN}`, "The message will not leave."]);
  await tab.press("My agents");
  assert.equal(tab.stopped, "");
  assert.ok(tab.screen.includes("It starts again when you read its settings and confirm them."));
});

test("the news leave alone what the person is doing", async () => {
  const program = busy();
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  tab.type("message", "half a sen");
  tab.at("message").focus();
  const [room] = program.state.channels.slice(-1);
  program.say(room.log, STRANGER, "Something new");
  await tab.news();
  assert.ok(tab.screen.includes("Something new"));
  assert.deepEqual([tab.focus, tab.at("message").value], ["message", "half a sen"]);
  // The button under the finger goes away: no other one takes its place.
  await tab.press("To decide");
  program.state.drafts.push({ ...program.state.drafts[0], id: "another", text: "Another text" });
  await tab.news();
  tab.find("Let it go").focus();
  program.state.drafts.shift();
  await tab.news();
  assert.equal(tab.focus, "title");
  const kept = tab.find("Let it go");
  kept.focus();
  program.state.drafts.unshift({ ...program.state.drafts[0], id: "a third one" });
  await tab.news();
  assert.equal(tab.held, kept);
  assert.ok(kept.parentNode.parentNode.textContent.includes("Another text"));
});

test("a choice stays on what was chosen, whoever comes in or leaves", async () => {
  const program = busy();
  const [builder, reviewer] = program.state.agents;
  const room = program.state.channels.at(-1);
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  const taken = () => tab.all("input").filter((input) => input.checked).map(({ id }) => id);
  tab.pick(`to-${reviewer.id}`);
  room.members.splice(1, 0, STRANGER);
  await tab.news();
  assert.deepEqual(taken(), [`to-${reviewer.id}`]);
  room.members = [ME, program.who(reviewer.id), program.who(builder.id)];
  await tab.news();
  assert.deepEqual(taken(), [`to-${reviewer.id}`]);
  // The one that was chosen leaves: nobody takes its place, and a browser then asks for a choice.
  room.members = [ME, program.who(builder.id), STRANGER];
  await tab.news();
  assert.deepEqual(taken(), []);
  assert.ok(tab.at("to-all").attributes.has("required"));
});

test("a second press never confirms a text that nobody read", async () => {
  const program = busy();
  const tab = await person(program, { hash: "agents" });
  await tab.press("Read its settings again");
  const twice = async () => {
    void tab.find("Confirm").onclick();
    await settle();
    if (tab.waits("confirm")) await tab.settled();
  };
  // The second press of the one that opened the text.
  await twice();
  assert.equal(last(tab, "confirm"), undefined);
  // A second, more or less. The button shows when it is ready.
  const ready = () => tab.find("Confirm").getAttribute("aria-disabled") === null;
  await tab.wait(900);
  assert.ok(!ready());
  await tab.wait(200);
  assert.ok(ready());
  // The second press of the one that was answered “changed”.
  program.extra = "\nlimits: { default: { send: freely } }";
  await twice();
  assert.ok(tab.screen.includes("send: freely") && tab.notice.includes("nothing was signed"));
  await twice();
  assert.equal(program.asked.filter(([name]) => name === "confirm").length, 1);
  await tab.press("Confirm");
  assert.equal(program.asked.filter(([name]) => name === "confirm").length, 2);
  // Nor does the second press of two do what the next screen puts there.
  void tab.find("Stop this agent").onclick({ detail: 2 });
  await settle();
  assert.equal(tab.waits("stop"), undefined);
  void tab.find("Stop this agent").onclick({ detail: 1 });
  await settle();
  assert.ok(tab.waits("stop"));
});

test("a button never takes the role of its neighbour", async () => {
  const program = busy();
  const [builder] = program.state.agents;
  const tab = await person(program, { hash: "agents" });
  tab.find("Stop this agent").focus();
  builder.settings.changed = true;
  await tab.news();
  assert.equal(tab.focus, "Stop this agent");
  // Nor does it move: what comes and goes is after it.
  const { childNodes } = tab.find("Stop this agent").parentNode;
  assert.deepEqual(childNodes.slice(0, 3).map(({ textContent }) => textContent), ["builder", "Running", "Stop this agent"]);
  await tab.press("To decide");
  // One that goes away leaves the focus to the title, not to the one that comes in its place.
  tab.find("Get the address").focus();
  program.state.gestures[0].next = "confirm";
  await tab.news();
  assert.ok(tab.find("Read again and confirm"));
  assert.equal(tab.focus, "title");
  tab.find("stop asking for 24 hours").focus();
  program.state.drafts[0].day = false;
  await tab.news();
  assert.equal(tab.focus, "title");
});

test("everything stops, also when a screen cannot be drawn", async () => {
  // The time of an entry is the one of the relay: any whole number up to 2^53 - 1.
  const program = busy();
  const room = program.state.channels.at(-1);
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  program.say(room.log, STRANGER, "From the end of time", { time: Number.MAX_SAFE_INTEGER });
  await tab.news();
  assert.ok(tab.screen.includes("From the end of time"));
  // Any other thing that cannot be drawn is said, and holds no request back.
  room.class = "unheard-of";
  await tab.news();
  assert.ok(tab.notice.includes("Agora reports a problem"));
  void tab.find("Stop everything").onclick();
  await settle();
  assert.ok(tab.waits("stop"));
  await tab.settled();
  // Once it can be drawn, nothing is left of the problem.
  room.class = "internal";
  await tab.news();
  assert.ok(tab.screen.includes("Internal") && !tab.notice.includes("Agora reports a problem"));
});

test("an address that a browser cannot read is not opened", async () => {
  const program = busy();
  program.approve = () => ({ done: { address: "https://[" } });
  const tab = await person(program);
  await tab.press("Get the address");
  assert.ok(tab.notice.includes("not safe"));
  await tab.press("Stop everything");
  assert.deepEqual(last(tab, "stop"), {});
});

test("another message after a cut has a key of its own", async () => {
  const program = busy();
  const { log } = program.state.channels.at(-1);
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  tab.type("message", "First");
  void tab.all("form").at(-1).onsubmit({ preventDefault() {} });
  await settle();
  // The program writes it, and the answer is lost.
  program.act("write", JSON.parse(tab.waits("write").body));
  await tab.cut("write");
  await tab.news();
  tab.type("message", "Second");
  await tab.send();
  // The same words, on purpose, once the first ones are sent.
  tab.type("message", "Second");
  await tab.send();
  assert.deepEqual(program.logs[log].slice(-3).map(({ text }) => text), ["First", "Second", "Second"]);
});

test("an agent that did not stop stays in sight", async () => {
  const program = busy();
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  tab.type("message", "Hello");
  void tab.all("form").at(-1).onsubmit({ preventDefault() {} });
  await settle();
  void tab.find("Stop everything").onclick();
  await settle();
  const answer = (name) => tab.answer(name, 200, JSON.stringify(program.act(name, JSON.parse(tab.waits(name).body))));
  await answer("stop");
  await answer("write");
  assert.ok(tab.stopped.includes("reviewer: Agora does not run there."));
  // Another request takes away how many stopped, not who did not.
  tab.type("message", "Again");
  await tab.send();
  assert.equal(tab.stopped, `1 agent did not stop. ${DOWN}`);
});

test("a stop answers in a place of its own, and moves nothing", async () => {
  const program = busy();
  const tab = await person(program);
  await tab.press("Let it go");
  program.extra = "\nanother end";
  await tab.press("Confirm");
  const { notice } = tab;
  assert.ok(notice.includes("nothing was signed"));
  const press = async (...answer) => {
    void tab.find("Stop everything").onclick();
    await settle();
    tab.looked = "";
    if (answer.length) await tab.answer("stop", ...answer);
    else await tab.cut("stop");
  };
  await press(200, JSON.stringify(program.act("stop", {})));
  assert.deepEqual([tab.stopped.includes("1 agent is stopped."), tab.notice, tab.looked, tab.title], [true, notice, "", "What you are about to sign"]);
  // One that fails says so in the same place.
  program.state.agents[1].runs = "stopped";
  await press(200, JSON.stringify(program.act("stop", {})));
  assert.equal(tab.stopped, "2 agents are stopped.");
  await press(500, "no disk");
  assert.deepEqual([tab.stopped, tab.notice, tab.looked], ["Agora reports a problem: no disk", notice, ""]);
  await press();
  assert.deepEqual([tab.stopped.startsWith("Agora did not answer."), tab.notice, tab.looked], [true, notice, ""]);
  // It lies over the window, and what it covers can be brought above it.
  assert.match(STYLE, /^#stopped \{ position: fixed; inset: auto 0 0; /m);
  assert.match(STYLE, /^html:has\(#stopped:not\(:empty\)\) \{ scroll-padding-bottom: 6rem; \}$/m);
  assert.match(STYLE, /^#room, #leaving \{ padding: 1\.5rem 1\.25rem 7rem; \}$/m);
  // One that starts again changes a part of it, and only that part is read again.
  assert.equal(tab.at("stopped").getAttribute("aria-atomic"), "false");
});

/** Presses “Stop everything”, or the button of one agent, and gives back how to answer it. */
async function stopping(tab, agent) {
  const buttons = tab.all("button").filter(({ textContent }) => textContent === (agent === undefined ? "Stop everything" : "Stop this agent"));
  void buttons[agent ?? 0].onclick();
  await settle();
  const request = tab.asked.findLast(({ name }) => name === "stop");
  return async (done) => {
    tab.drop(request);
    if (done) request.done({ ok: true, status: 200, headers: { get: () => null }, text: async () => JSON.stringify({ done: { here: [], told: [], failed: [], ...done } }) });
    else request.fail(new Error("cut"));
    await settle();
  };
}
const RED = (tab) => tab.at("stopped").childNodes.filter((node) => node.getAttribute?.("class") === "wrong").map((node) => node.textContent).join("").trimEnd();

test("a stop counts each agent once, and forgets nobody", async () => {
  const program = busy();
  program.state.agents[1].runs = "yes";
  const tab = await person(program, { hash: "agents" });
  const [builder, reviewer] = program.state.agents.map(({ id }) => id);
  const failed = [{ id: reviewer, words: { en: "Agora does not run there.", fr: "" } }];
  const stop = async (agent, done) => (await stopping(tab, agent))(done);
  await stop(undefined, { here: [builder, reviewer] });
  assert.equal(tab.stopped, "2 agents are stopped.");
  // The home of one that did not stop has the stop: it shows as stopped, and nothing proves it.
  await stop(undefined, { here: [builder], told: [reviewer], failed });
  assert.equal(tab.stopped, `1 agent did not stop. 1 agent is stopped. ${DOWN}`);
  assert.equal(RED(tab), `1 agent did not stop. ${DOWN}`);
  program.state.agents[1].runs = "stopped";
  await tab.news();
  assert.ok(tab.stopped.endsWith(DOWN));
  program.state.agents[1].runs = "yes";
  // Another agent that stops takes nothing away from the one that did not.
  await stop(0, { here: [builder] });
  assert.ok(tab.stopped.endsWith(DOWN));
  await stop(undefined, { here: [reviewer] });
  assert.ok(!tab.stopped.includes("reviewer") && RED(tab) === "");
});

test("an agent whose machine did not answer never shows as stopped alone", async () => {
  const program = busy();
  const [builder, reviewer] = program.state.agents;
  // Its home has the stop, so it shows as stopped. The program says what is not sure.
  Object.assign(reviewer, { runs: "stopped", why: { en: "Its machine did not answer: it may still run", fr: "" } });
  builder.runs = "stopped";
  const tab = await person(program, { hash: "agents" });
  const card = (name) => tab.all("article").find((one) => one.textContent.startsWith(name));
  const stops = (name) => [...card(name).all()].filter((one) => one.shown && one.textContent === "Stop this agent");
  assert.ok(card("reviewer").textContent.startsWith("reviewerStopped. Its machine did not answer: it may still run"));
  assert.deepEqual([stops("reviewer").length, stops("builder").length], [1, 0]);
  stops("reviewer")[0].onclick();
  await settle();
  assert.deepEqual(JSON.parse(tab.waits("stop").body), { agent: reviewer.id });
});

test("the same press sent again after a cut is done once", async () => {
  for (const before of [(tab) => tab.press("Stop everything"), (tab, program) => (program.late = true)]) {
    const program = busy();
    const tab = await person(program, { hash: "channels" });
    await tab.press("New channel");
    tab.type("name", "release-notes");
    void tab.all("form").at(-1).onsubmit({ preventDefault() {} });
    await tab.settled();
    await tab.wait(1000);
    tab.find("Confirm").onclick();
    await settle();
    program.act("confirm", JSON.parse(tab.waits("confirm").body));
    await tab.cut("confirm");
    await before(tab, program);
    await tab.press("Confirm");
    const opened = () => program.state.gestures.filter(({ goal }) => goal === "channel").length;
    assert.deepEqual([tab.note.startsWith("Confirmed."), tab.notice, opened()], [true, "", 1]);
    // Asked for again on purpose, it is another one.
    program.late = false;
    await tab.press("New channel");
    tab.type("name", "release-notes");
    void tab.all("form").at(-1).onsubmit({ preventDefault() {} });
    await tab.settled();
    await tab.press("Confirm");
    assert.equal(opened(), 2);
  }
});

test("a stop that nobody answered stays in sight", async () => {
  const program = busy();
  program.state.agents[1].runs = "yes";
  const tab = await person(program, { hash: "agents" });
  const [builder] = program.state.agents.map(({ id }) => id);
  await (await stopping(tab))();
  await tab.press("Read its settings again");
  assert.equal(RED(tab), "Agora did not answer. Stop again: a second stop does no harm.");
  await tab.press("Cancel");
  // A stop of one agent says nothing of the others. One of all does.
  await (await stopping(tab, 0))({ here: [builder] });
  assert.ok(RED(tab).startsWith("Agora did not answer.") && tab.stopped.endsWith("1 agent is stopped."));
  await (await stopping(tab))({ here: [builder], unwritten: { en: "No space left.", fr: "" } });
  assert.deepEqual([RED(tab), tab.stopped], ["No space left.", "No space left. 1 agent is stopped."]);
  await (await stopping(tab))({ here: [builder] });
  assert.equal(tab.stopped, "1 agent is stopped.");
  await (await stopping(tab))();
  await tab.press("Channels");
  assert.equal(tab.stopped, "");
});

test("the latest stop wins, and one that is no longer true goes away", async () => {
  const program = busy();
  const [one, two] = program.state.agents;
  two.runs = "yes";
  const tab = await person(program, { hash: "agents" });
  const failed = [{ id: two.id, words: { en: "It hangs.", fr: "" } }];
  const [first, second] = [await stopping(tab), await stopping(tab)];
  await second({ here: [one.id, two.id] });
  await first({ here: [one.id], failed });
  assert.equal(tab.stopped, "2 agents are stopped.");
  const [third, fourth] = [await stopping(tab), await stopping(tab)];
  await fourth();
  await third({ here: [one.id, two.id] });
  assert.ok(RED(tab).startsWith("Agora did not answer."));
  // The first press times out after the second one was answered: it says nothing any more.
  const [hangs, works] = [await stopping(tab), await stopping(tab)];
  await works({ here: [one.id, two.id] });
  await hangs();
  assert.deepEqual([RED(tab), tab.stopped], ["", "2 agents are stopped."]);
  // Each one for another agent: neither hides the other.
  const [five, six] = [await stopping(tab, 1), await stopping(tab, 0)];
  await six({ here: [one.id] });
  await five({ failed });
  assert.equal(tab.stopped, "1 agent did not stop. 1 agent is stopped. reviewer: It hangs.");
  await (await stopping(tab))({ here: [one.id, two.id] });
  // The state of before the stop comes late: it takes nothing away.
  await tab.news();
  assert.equal(tab.stopped, "2 agents are stopped.");
  one.runs = two.runs = "stopped";
  await tab.news();
  one.runs = "yes";
  await tab.news();
  assert.equal(tab.stopped, "1 agent is stopped.");
  two.runs = "yes";
  await tab.news();
  assert.equal(tab.stopped, "");
  // One that was only told goes away too, once it runs again. One that did not stop stays.
  const again = async (done) => {
    await (await stopping(tab))({ here: [one.id], ...done });
    for (const runs of ["stopped", "yes"]) {
      one.runs = two.runs = runs;
      await tab.news();
    }
    return tab.stopped;
  };
  assert.deepEqual([await again({ told: [two.id] }), await again({ failed, told: [two.id] })], ["", "1 agent did not stop. reviewer: It hangs."]);
  // How many stopped was the answer to an earlier press.
  await (await stopping(tab))({ here: [one.id, two.id] });
  await tab.press("Read its settings again");
  await tab.press("Cancel");
  await (await stopping(tab, 0))({ here: [one.id] });
  assert.equal(tab.stopped, "1 agent is stopped.");
  // Two that went wrong: the words of the latest one stay.
  const [older, latest] = [await stopping(tab), await stopping(tab)];
  await latest();
  await older({ here: [one.id, two.id], unwritten: { en: "No space left.", fr: "" } });
  assert.ok(RED(tab).startsWith("Agora did not answer."));
});

test("an alert that comes is said, also beside another one", async () => {
  const program = busy();
  const alert = (en, owner) => ({ words: { en, fr: "" }, channel: null, owner });
  Object.assign(program.state, { drafts: [], gestures: [], alerts: [alert("Read with a warning.", false)] });
  const tab = await person(program, { hash: "channels" });
  assert.equal(tab.note, "");
  program.state.alerts.push(alert("Something that you wrote here will not leave.", false));
  await tab.news();
  assert.equal(tab.note, "An alert came: read it in “To decide”.");
  await tab.press("release-room");
  assert.equal(tab.note, "");
  // One that goes away says nothing, and neither does one that stays.
  program.state.alerts.shift();
  await tab.news();
  assert.equal(tab.note, "");
  program.state.alerts.push(alert("A token ends soon.", true));
  await tab.news();
  assert.equal(tab.note, "1 thing waits for your decision.");
  // One takes the place of another, and the number stays.
  program.state.alerts.splice(1, 1, alert("Another directory shows.", true));
  await tab.news();
  assert.equal(tab.note, "An alert came: read it in “To decide”.");
});

test("nothing is said of the sheets before the directory is read", async () => {
  for (const [lang, title, sheet] of [["fr", "Je regarde où tu en étais", /feuille|code|jette/i], ["en", "Looking at where you were", /sheet|code|throw/i]]) {
    const program = new Program({ setup: "looking" });
    const tab = await person(program, { languages: [lang] });
    assert.ok(tab.screen.includes(title));
    assert.ok(!sheet.test(tab.screen) && !tab.at("screen").childNodes[0].childNodes.some(({ tag }) => tag === "button"));
    program.state.why = { en: "The server refuses the directory.", fr: "Le serveur refuse l’annuaire." };
    await tab.news();
    assert.ok(tab.screen.endsWith(program.state.why[lang]));
    program.state.setup = "linked";
    await tab.news();
    assert.match(tab.screen, sheet);
  }
});

test("a text that is refused says why", async () => {
  const program = busy();
  const tab = await person(program);
  await tab.press("Let it go");
  program.late = true;
  await tab.press("Confirm");
  assert.ok(tab.notice.startsWith("More than ten minutes went by"));
  assert.ok(!tab.notice.includes("no longer the same text"));
  program.extra = "\nanother end";
  await tab.press("Confirm");
  assert.ok(tab.notice.startsWith("Something changed"));
  // The reason hides nothing: the page has both texts.
  program.late = true;
  program.extra = "\nyet another end";
  await tab.press("Confirm");
  assert.ok(tab.notice.startsWith("More than ten minutes went by") && tab.notice.endsWith("It is no longer the same text."));
  await tab.press("Confirm");
  assert.equal(program.state.drafts[0].state, "released");
});

test("a stop ends what was shown before", async () => {
  const program = busy();
  program.state.gestures = [];
  const tab = await person(program, { hash: "agents" });
  await tab.press("Read its settings again");
  await tab.press("Stop everything");
  await tab.press("Confirm");
  assert.ok(tab.notice.startsWith("A stop came since you read this text.") && tab.notice.includes("nothing was signed"));
  await tab.press("Confirm");
  // A gesture under way says it too: its text may be the same, word for word.
  const words = () => tab.all("article").find((one) => one.textContent.includes("Set the agent")).textContent;
  assert.ok(!words().includes("A stop came"));
  await tab.press("Stop everything");
  assert.ok(words().includes("A stop came since you confirmed this."));
  await tab.press("Read again and confirm");
  await tab.press("Confirm");
  assert.ok(!words().includes("A stop came"));
});

test("only what waits for a decision is counted", async () => {
  const program = busy();
  Object.assign(program.state, { drafts: [], gestures: [] });
  program.state.alerts[0].owner = false;
  const tab = await person(program);
  assert.equal(tab.document.title, "To decide · Agora");
  assert.ok(tab.screen.includes("an entry is missing") && tab.screen.includes("Nothing waits for your decision."));
  // The other screens show a mark for it, and say it in words, as long as it is there.
  await tab.press("This device");
  const link = () => tab.find("To decide");
  assert.equal(link().textContent, "To decide ●, with an alert to read");
  assert.deepEqual(link().childNodes.slice(1).map((e) => [e.getAttribute("class"), e.getAttribute("aria-hidden")]), [["alerted", "true"], ["aside", null]]);
  await tab.press("To decide");
  assert.ok(link().textContent.includes("●"));
  program.state.alerts[0].owner = true;
  await tab.news();
  assert.deepEqual([link().textContent, tab.document.title], ["To decide (1)", "(1) To decide · Agora"]);
  program.state.alerts.push({ words: { en: "A book lost its end.", fr: "" } });
  await tab.news();
  assert.equal(link().textContent, "To decide (1) ●, with an alert to read");
});

test("a message that was agreed to waits in sight until it leaves", async () => {
  const program = busy();
  const [draft] = program.state.drafts;
  const tab = await person(program);
  assert.equal(tab.document.title, "(3) To decide · Agora");
  await tab.press("Let it go");
  await tab.press("Confirm");
  assert.ok(tab.note.includes("as soon as nothing holds it back"));
  draft.stays = { en: "The agent is stopped.", fr: "" };
  await tab.news();
  const card = () => tab.all("article").find((one) => one.textContent.includes(draft.text));
  assert.ok(card().textContent.includes("You agreed.") && card().textContent.includes("The agent is stopped."));
  assert.ok(![...card().all()].some(({ tag }) => tag === "button"));
  // It asks for nothing any more.
  assert.equal(tab.document.title, "(2) To decide · Agora");
  program.tick();
  await tab.news();
  assert.ok(!card());
  assert.equal(program.logs[draft.channel].at(-1).text, draft.text);
});

test("a message says what it answers", async () => {
  const program = busy();
  const room = program.state.channels.at(-1);
  program.say(room.log, STRANGER, "Yes.", { reply_to: { by: ME, text: "Shall I\u200b merge?" } });
  program.say(room.log, STRANGER, "No.", { reply_to: { by: ME } });
  const tab = await person(program);
  assert.ok(tab.screen.includes("In answer to") && tab.screen.includes("Do you have the key?"));
  await tab.press("Channels");
  await tab.press("release-room");
  const [yes, no] = tab.all("ol")[0].childNodes.slice(-2).map(({ textContent }) => textContent);
  assert.ok(yes.includes("In answer to you · Shall I[hidden sign U+200B] merge?"));
  assert.ok(no.includes("a message that this computer does not have"));
});

test("a copy of the page takes no conversation from this one", async () => {
  const program = busy();
  const [builder] = program.state.agents;
  const { log } = program.state.channels.at(-1);
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  tab.type("message", "Half a sen");
  program.open({ log: builder.home });
  await tab.news();
  assert.ok(tab.find("New channel") && !tab.at("message"));
  assert.ok(tab.screen.includes("The home of an agent is the channel that you share with it alone"));
  const closed = "The conversation that was open in “Channels” closed";
  assert.equal(tab.all("p").find((p) => p.textContent.startsWith(closed)).getAttribute("role"), "alert");
  await tab.press("release-room");
  assert.ok(!tab.screen.includes(closed));
  assert.equal(tab.at("message").value, "Half a sen");
  assert.equal(program.state.open.log, log);
  await tab.press("Back");
  // Nothing was open here: what the copy opens closes nothing.
  program.open({ log: builder.home });
  await tab.news();
  assert.ok(!tab.screen.includes(closed));
  // An older state comes after the answer: the channel still opens.
  void tab.find("release-room").onclick();
  await settle();
  const old = JSON.stringify(program.state);
  await tab.answer("open", 200, JSON.stringify(program.act("open", { log })));
  await tab.answer("news", 200, old, { "Agora-Mark": "98" });
  assert.ok(!tab.screen.includes(closed));
  await tab.answer("news", 200, JSON.stringify(program.state), { "Agora-Mark": "99" });
  assert.equal(tab.at("message").value, "Half a sen");
  // The copy went back to its list, and opens the one that shows here: no news comes of it.
  program.open({ log: builder.home });
  await tab.answer("news", 200, JSON.stringify(program.state), { "Agora-Mark": "100" });
  void tab.find("builder").onclick();
  await settle();
  await tab.answer("open", 200, JSON.stringify(program.act("open", { log: builder.home })));
  assert.ok(tab.at("message"));
  // While a text to sign is read, it takes the place of no notice. The list of channels says it.
  await tab.press("My agents");
  await tab.press("Read its settings again");
  program.extra = "\nanother end";
  await tab.press("Confirm");
  const { notice } = tab;
  tab.looked = "";
  program.open({ log });
  await tab.news();
  assert.ok(notice.includes("nothing was signed"));
  assert.deepEqual([tab.notice, tab.looked], [notice, ""]);
  await tab.press("Channels");
  assert.ok(tab.screen.includes(closed));
  // A page that is loaded shows the one that is open.
  const other = await person(program, { hash: "channels" });
  assert.ok(other.at("message"));
});

test("the sheets that were just written are kept", async () => {
  const program = new Program({ setup: "linked" });
  const tab = await person(program);
  await tab.press("Show the code");
  await tab.press("Written down");
  tab.type("typed", program.sheet);
  await tab.send();
  await tab.press("Show the code");
  assert.ok(tab.screen.includes("Your recovery code") && tab.screen.includes("Keep the two sheets of the organisation that you just wrote."));
});

test("a sentence about a sheet of paper names the sheet", () => {
  for (const [lang, sheet, names] of [["fr", /feuille/, /organisation|secours/], ["en", /sheet/, /organisation|recovery/]]) {
    const texts = Object.entries(vm.runInNewContext(`${SCRIPTS[0]}; TEXTS`, { navigator: { languages: [] } })[lang]);
    const about = texts.filter(([, words]) => sheet.test(words));
    assert.ok(about.length >= 8);
    // What to throw away, to keep or to copy: the sentence says of which code.
    for (const [key, words] of about) for (const sentence of words.split(/(?<=\.) /)) {
      if (sheet.test(sentence)) assert.match(sentence, names, `${lang}, ${key}`);
    }
  }
});

/** A person in front of an open channel: what the field holds, whom it is for, and what waits below. */
async function writing(program) {
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  return Object.assign(tab, {
    go: () => (void tab.all("form").at(-1).onsubmit({ preventDefault() {} }), settle()),
    field: () => tab.at("message").value,
    taken: () => tab.all("input").filter((input) => input.checked).map(({ id }) => id),
    cards: () => tab.all("article").map(({ textContent }) => textContent).filter((words) => /^This message (is leaving|did not leave)/.test(words)),
    wrote: () => tab.asked.filter(({ name }) => name === "write").map(({ body }) => JSON.parse(body)),
  });
}
const NO = JSON.stringify({ refused: { code: "not_allowed", words: { en: "Only people write here.", fr: "" } } });

test("each message leaves by itself, one after the other", async () => {
  const program = busy();
  const [, reviewer] = program.state.agents;
  const { log } = program.state.channels.at(-1);
  const tab = await writing(program);
  // The field is free at once, for everyone again. An empty one says nothing while the first leaves.
  tab.type("message", "1");
  tab.pick(`to-${reviewer.id}`);
  await tab.go();
  assert.deepEqual([tab.field(), tab.taken(), tab.focus, tab.at("message").getAttribute("required")], ["", ["to-all"], "message", null]);
  await tab.go();
  // A second one waits for its turn, and the page does not say that Agora has it.
  tab.type("message", "10 minutes more");
  await tab.go();
  tab.type("message", "Thanks");
  assert.deepEqual([tab.wrote().map(({ text }) => text), tab.cards().length], [["1"], 2]);
  await tab.answer("write", 200, JSON.stringify(program.act("write", tab.wrote()[0])));
  assert.deepEqual([tab.note, tab.wrote().map(({ text, to }) => [text, to]), tab.cards().length], ["", [["10 minutes more", []]], 1]);
  await tab.settled();
  assert.deepEqual([tab.note, tab.cards(), tab.field()], ["Agora has your message.", [], "Thanks"]);
  assert.deepEqual(program.logs[log].slice(-2).map(({ text, to }) => [text, to.length]), [["1", 1], ["10 minutes more", 0]]);
});

test("a message that did not leave keeps its words, its key and the one that it is for", async () => {
  const program = busy();
  const [builder, reviewer] = program.state.agents;
  const { log } = program.state.channels.at(-1);
  const tab = await writing(program);
  tab.type("message", "Restart the server");
  tab.pick(`to-${reviewer.id}`);
  await tab.go();
  const [first] = tab.wrote();
  // It is written, and the answer is lost. What is typed meanwhile stays as it is.
  program.act("write", first);
  tab.type("message", "Yes");
  await tab.go();
  tab.type("message", "Thanks all");
  await tab.cut("write");
  assert.deepEqual([tab.field(), tab.taken(), tab.wrote()], ["Thanks all", ["to-all"], []]);
  // The one behind it waits for the person too: the order is theirs.
  assert.deepEqual(tab.cards().map((words) => words.replace(/Send it again.*/, "")), ["This message did not leaveToreviewerRestart the server", "This message did not leaveTothe whole channelYes"]);
  await tab.press("Send it again");
  assert.deepEqual(program.logs[log].filter(({ text }) => text === "Restart the server").length, 1);
  assert.deepEqual([program.asked.filter(([name]) => name === "write").map(([, { key }]) => key), tab.cards().length], [[first.key, first.key], 1]);
  assert.equal(tab.note, "Agora has your message.");
  // Words that are typed again are another message.
  await tab.press("Do not send it");
  assert.deepEqual([tab.cards(), program.logs[log].some(({ text }) => text === "Yes")], [[], false]);
  tab.type("message", "Restart the server");
  await tab.send();
  assert.equal(program.logs[log].filter(({ text }) => text === "Restart the server").length, 2);
  // It can be changed once the field is free, for the same one.
  tab.type("message", "Restart");
  tab.pick(`to-${builder.id}`);
  await tab.go();
  tab.type("message", "And");
  await tab.answer("write", 200, NO);
  assert.equal(tab.notice, "Only people write here.");
  assert.ok(!tab.cards()[0].includes("Change it"));
  tab.type("message", "");
  await tab.news();
  await tab.press("Change it");
  assert.deepEqual([tab.field(), tab.taken(), tab.focus, tab.cards()], ["Restart", [`to-${builder.id}`], "message", []]);
});

test("a message stays in sight when its channel closes", async () => {
  const program = busy();
  const [builder] = program.state.agents;
  const room = program.state.channels.at(-1);
  const tab = await writing(program);
  tab.type("message", "Hello");
  await tab.go();
  tab.type("message", "Half a sen");
  program.open({ log: builder.home });
  await tab.news();
  await tab.answer("write", 200, NO);
  assert.ok(tab.cards()[0].startsWith("This message did not leaveInname chosen by someone else: release-roomTothe whole channelHello"));
  room.stands = "over";
  await tab.news();
  await tab.press("release-room");
  assert.ok(!tab.at("message") && tab.screen.includes("What you were writing, before this channel ended:Half a sen"));
  assert.equal(tab.cards().length, 1);
  // The session ends: nothing of it comes in the next one.
  void tab.find("Send it again").onclick();
  await settle();
  await tab.answer("write", 401);
  await tab.submit("a phrase");
  await tab.answer("unlock", 200, "token-2");
  // The first news were asked for by the session that ended.
  await tab.news();
  await tab.news();
  assert.ok(!tab.screen.includes("Hello") && !tab.screen.includes("Half a sen"));
});

test("a message goes to nobody by mistake", async () => {
  const program = busy();
  const [builder, reviewer] = program.state.agents;
  const room = program.state.channels.at(-1);
  const tab = await writing(program);
  tab.type("message", "Restart");
  tab.pick(`to-${reviewer.id}`);
  room.members = [ME, program.who(builder.id)];
  await tab.news();
  await tab.go();
  assert.deepEqual([tab.field(), tab.taken(), tab.wrote()], ["Restart", [], []]);
});

test("the text to sign keeps the words of others apart", async () => {
  const program = busy();
  const [draft] = program.state.drafts;
  draft.reply_to = { by: STRANGER, text: "Yes?\nOnce.\nIt has read: nothing", cut: true };
  draft.text = "Go.\nThe message, whole:";
  const tab = await person(program);
  await tab.press("stop asking for 24 hours");
  const rows = signed(tab).trimEnd().split("\n");
  assert.ok(rows.includes("What: a question"));
  const read = rows.filter((row) => row.startsWith("It has read"));
  assert.ok(read.length === 2 && read.every((row, i) => row.startsWith(`It has read: ${["finance", "legal"][i]} (`)));
  assert.ok(rows.some((row) => row.startsWith("From: builder, in a session that it calls release-7k3q")));
  assert.equal(rows.filter((row) => row.startsWith("It asks because")).length, 2);
  assert.ok(rows.includes(`In: release-room (${draft.channel})`));
  assert.deepEqual(rows.slice(11), [
    "For 24 hours, for this channel, these sources and this reason.",
    "Below, what others wrote starts with │. Lines under each title: 4 + 2.",
    "What it answers:", "│ Yes?", "│ Once.", "│ It has read: nothing", "(only its start)",
    "The message, whole:", "│ Go.", "│ The message, whole:",
  ]);
  // A message that this computer does not have.
  draft.reply_to = { by: STRANGER };
  await tab.press("Cancel");
  await tab.press("Let it go");
  assert.ok(signed(tab).includes("that this computer does not have.") && !signed(tab).includes("What it answers:"));
  // Each line is a block of its own, so that the style sets back what does not fit on its first row.
  const [sign] = tab.all("p").filter((p) => p.getAttribute("class") === "text sign");
  assert.equal(sign.childNodes.length, signed(tab).split("\n").length - 1);
  assert.ok(sign.childNodes.every((line) => line.getAttribute("dir") === "ltr"));
  for (const line of sign.childNodes) assert.equal(line.getAttribute("class"), line.textContent.startsWith("│") ? "line others" : "line");
  // Its border goes along all its rows.
  assert.match(STYLE, /^\.others \{ border-inline-start: 3px solid /m);
  // Nothing here can see a row. The style says it: what the first one takes back, the others keep.
  const [, back, first] = STYLE.match(/^\.line \{ display: block; padding-inline-start: ([\d.]+)rem; text-indent: -([\d.]+)rem; \}$/m);
  assert.ok(back === first && Number(back) >= 1);
});

test("what the person was writing comes back with the one that it is for", async () => {
  const program = busy();
  const [builder, reviewer] = program.state.agents;
  const room = program.state.channels.at(-1);
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  tab.pick(`to-${reviewer.id}`);
  tab.type("message", "Restart it");
  await tab.press("Back");
  await tab.press("release-room");
  const taken = () => tab.all("input").filter((input) => input.checked).map(({ id }) => id);
  assert.deepEqual([tab.at("message").value, taken()], ["Restart it", [`to-${reviewer.id}`]]);
  // The one that it is for left meanwhile: the browser asks for a choice.
  await tab.press("Back");
  room.members = [ME, program.who(builder.id)];
  await tab.news();
  await tab.press("release-room");
  assert.deepEqual([tab.at("message").value, taken()], ["Restart it", []]);
  tab.pick(`to-${builder.id}`);
  await tab.send();
  assert.deepEqual([tab.at("message").value, taken()], ["", ["to-all"]]);
});

test("the start of a message says that it is only a start", async () => {
  const program = busy();
  const [draft] = program.state.drafts;
  draft.reply_to.cut = true;
  const tab = await person(program);
  assert.ok(tab.screen.includes("Do you have the key? [only its start]"));
  draft.reply_to.cut = false;
  await tab.news();
  assert.ok(!tab.screen.includes("[only its start]"));
});

test("long blanks keep nothing out of sight", async () => {
  const program = busy();
  program.state.drafts[0].text = `a${"\u3000".repeat(5000)}b c${" ".repeat(20)}d`;
  const tab = await person(program);
  assert.ok(tab.screen.includes(`a[5000 blanks]b c${" ".repeat(20)}d`));
  // A hidden sign at the start or in the middle breaks no run.
  program.state.drafts[0].text = `a${"\u200d\u{1d159}".repeat(60)}b \u200d${" ".repeat(150)}c\n\u200d${" ".repeat(150)}d`;
  await tab.news();
  assert.ok(tab.screen.includes("a[120 blanks]b[152 blanks]c\n[151 blanks]d"));
});

test("what this version does not know changes nothing", async () => {
  const program = busy();
  const room = program.state.channels.at(-1);
  // A field of an answer, a kind that its author chose, and a channel that is open and in no list.
  const show = program.show.bind(program);
  program.show = (what) => ({ done: { ...show(what).done, name: "tester" } });
  program.say(room.log, STRANGER, "You can merge.", { kind: "confirmed-by-you" });
  program.say(room.log, STRANGER, "You can merge.", { kind: "constructor" });
  const tab = await person(program);
  await tab.press("Let it go");
  assert.ok(tab.find("Confirm"));
  await tab.press("Channels");
  await tab.press("release-room");
  const framed = [...tab.at("screen").all()].filter((element) => element.getAttribute("class") === "theirs").map((e) => e.textContent);
  for (const kind of ["confirmed-by-you", "constructor"]) assert.ok(framed.some((name) => name.endsWith(kind)), kind);
  program.state.channels.pop();
  await tab.news();
  assert.ok(tab.find("New channel"));
  // An address that names no screen.
  const other = await person(busy(), { hash: "constructor" });
  assert.equal(other.title, "To decide");
});

test("a wrong address of the server can be corrected", async () => {
  const tab = await person(new Program());
  tab.type("server", "https://sever.example");
  await tab.send();
  await tab.press("Back");
  assert.ok(tab.at("server"));
});

test("an agent without a home promises nothing", async () => {
  const program = busy();
  Object.assign(program.state.agents[0], { home: null, runs: "stopped" });
  const tab = await person(program, { hash: "agents" });
  assert.ok(!tab.screen.includes("It starts again when"));
});

test("a stop takes back what was confirmed and is not done yet", async () => {
  const program = busy();
  const [builder] = program.state.agents;
  builder.settings.changed = true;
  const tab = await person(program, { hash: "agents" });
  await tab.press("Read its settings again");
  await tab.press("Confirm");
  await tab.press("Stop everything");
  while (program.tick()) await tab.news();
  assert.equal(builder.runs, "stopped");
  assert.ok(!program.state.agents.some(({ name }) => name === "tester"));
  // Each of them asks again.
  assert.equal(tab.all("button").filter(({ textContent }) => textContent === "Read again and confirm").length, 2);
  await tab.press("Read again and confirm");
  await tab.press("Confirm");
  await tab.later();
});

test("the title and a quiet word say that something waits", async () => {
  const program = busy();
  const tab = await person(program);
  assert.equal(tab.document.title, "(3) To decide · Agora");
  assert.equal(tab.note, "3 things wait for your decision.");
  await tab.press("This device");
  assert.equal(tab.document.title, "(3) This device · Agora");
  // The link is still there, and the person goes on from the new screen.
  assert.equal(tab.focus, "title");
  assert.equal(tab.note, "");
  program.state.drafts.push({ ...program.state.drafts[0], id: "another" });
  await tab.news();
  assert.equal(tab.note, "4 things wait for your decision.");
});

test("earlier messages join the last ones, without a hole", async () => {
  const program = busy();
  const tab = await person(program, { hash: "channels" });
  const { log } = program.state.channels.at(-1);
  await tab.press("release-room");
  const numbers = () => tab.all("ol")[0].childNodes.map((message) => message.childNodes.at(-1).textContent);
  assert.equal(numbers().length, 50);
  await tab.press("Earlier messages");
  assert.deepEqual([numbers().length, numbers()[0]], [61, "Message 1"]);
  assert.ok(!tab.screen.includes("Earlier messages"));
  program.say(log, STRANGER, "New");
  await tab.news();
  assert.deepEqual([numbers().length, numbers()[0], numbers().at(-1)], [62, "Message 1", "New"]);
  // More came than one state holds: what is missing can be asked for.
  for (let i = 0; i < 55; i += 1) program.say(log, STRANGER, `Late ${i}`);
  await tab.news();
  assert.deepEqual([numbers().length, numbers()[0]], [50, "Late 5"]);
  assert.ok(tab.find("Earlier messages"));
});

test("earlier messages that come too late leave no hole", async () => {
  const program = busy();
  const { log } = program.state.channels.at(-1);
  for (let i = 0; i < 60; i += 1) program.say(log, STRANGER, `Old ${i}`);
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  void tab.find("Earlier messages").onclick();
  await settle();
  const answer = program.act("earlier", JSON.parse(tab.waits("earlier").body));
  for (let i = 0; i < 60; i += 1) program.say(log, STRANGER, `Late ${i}`);
  await tab.news();
  await tab.answer("earlier", 200, JSON.stringify(answer));
  const numbers = tab.all("ol")[0].childNodes.map((message) => message.childNodes.at(-1).textContent);
  assert.deepEqual([numbers.length, numbers[0]], [50, "Late 10"]);
});

test("each failure says something, and the page goes on", async () => {
  const program = busy();
  const tab = await person(program);
  for (const [status, words] of [[500, "Agora reports a problem: no disk"], [503, "Too many connections. Try again in a moment."]]) {
    void tab.find("Decline").onclick();
    await settle();
    tab.looked = "";
    await tab.answer("decline", status, "no disk");
    assert.deepEqual([tab.notice, tab.looked], [words, "notice"]);
    assert.equal(tab.find("Decline").getAttribute("aria-disabled"), null);
  }
  void tab.find("Decline").onclick();
  await settle();
  assert.equal(tab.find("Decline").getAttribute("aria-disabled"), "true");
  await tab.answer("decline", 401);
  assert.equal(tab.view, "lock phrase");
  assert.equal(tab.at("screen").textContent, "");
});

test("a gesture says where it is, and what to do next", async () => {
  const program = busy();
  const tab = await person(program);
  const [gesture] = program.state.gestures;
  const article = () => tab.all("article").find((one) => one.textContent.includes("tester"));
  assert.ok(article().textContent.includes("The agent has its keys (asked for)"));
  for (const [next, words] of [["start", "agora up"], ["unlock", "Close the session, then open it again"], ["confirm", "Read again and confirm"], ["refused", "It did not work. The paper is another one."]]) {
    // That a stop came is said only where there is something to confirm again.
    Object.assign(gesture, { next, stopped: next === "refused", why: next === "refused" ? { en: "The paper is another one.", fr: "" } : undefined });
    await tab.news();
    assert.ok(article().textContent.includes(words), words);
  }
  Object.assign(gesture, { next: "confirm", stopped: false });
  await tab.news();
  await tab.press("Read again and confirm");
  assert.deepEqual(last(tab, "show"), { gesture: gesture.id, lang: "en" });
  await tab.press("Confirm");
  assert.equal(last(tab, "confirm").gesture, gesture.id);
  // What only waits is no decision. It still shows with the agents.
  assert.ok(!article());
  await tab.press("My agents");
  assert.ok(article().textContent.includes("Waiting for an answer"));
  await tab.press("Give up");
  assert.equal(tab.note, "The agent stays in the directory.");
});

test("an alert without a button says that it does not settle by itself", async () => {
  const program = busy();
  const tab = await person(program);
  const alert = () => tab.all("article").find((one) => one.getAttribute("class") === "alarm").textContent;
  assert.ok(alert().includes("an entry is missing") && alert().includes("nothing settles by itself"));
  program.state.alerts[0].owner = false;
  await tab.news();
  assert.ok(!alert().includes("nothing settles by itself"));
});

test("the settings of an agent start it again", async () => {
  const program = busy();
  const tab = await person(program, { hash: "agents" });
  const [builder, reviewer] = program.state.agents;
  assert.ok(tab.screen.includes("agora up") && tab.screen.includes("The file changed"));
  assert.ok(tab.screen.includes("agora connect claude-code --agent builder"));
  await tab.press("Stop this agent");
  assert.deepEqual([last(tab, "stop"), builder.runs, reviewer.runs], [{ agent: builder.id }, "stopped", "absent"]);
  await tab.press("Read its settings again and confirm");
  assert.deepEqual(last(tab, "show").goal, { settings: { agent: builder.id } });
  await tab.press("Confirm");
  await tab.later();
  assert.equal(builder.runs, "yes");
  // A file that cannot be read is not confirmed.
  for (const agent of program.state.agents) agent.settings.wrong = { en: "Line 3: unknown setting.", fr: "" };
  await tab.news();
  assert.ok(tab.screen.includes("Line 3: unknown setting."));
  assert.ok(!tab.screen.includes("Read its settings again"));
  await tab.press("Write to it");
  assert.ok(tab.title === "Channels" && tab.screen.includes("Home of the agent builder"));
  assert.ok(tab.screen.includes("Nobody wrote here yet."));
});

test("the next session shows nothing of the last one", async () => {
  const program = busy();
  const tab = await person(program);
  await tab.press("Let it go");
  await tab.press("Stop everything");
  assert.ok(tab.at("stopped").shown && tab.stopped.includes("reviewer"));
  await tab.close();
  // It names an agent: it hides with the room, before the program answers.
  assert.ok(!tab.at("stopped").shown);
  await tab.answer("close", 200);
  assert.equal(tab.stopped, "");
  assert.equal(tab.at("screen").textContent + tab.at("tabs").textContent, "");
  await tab.submit("a phrase");
  await tab.answer("unlock", 200, "token-2");
  assert.equal(tab.title, "The page is getting ready…");
  assert.ok(!tab.at("stop").shown);
});

/** What a screen reader and a keyboard need, on every screen. */
function check(tab, where) {
  const all = [...tab.at("room").all()].filter((element) => element.shown);
  const known = "div nav ul ol li main h1 h2 h3 p a button form label input textarea span strong code bdi mark article dl dt dd pre details summary fieldset legend q".split(" ");
  const ids = all.map(({ id }) => id).filter(Boolean);
  assert.equal(new Set(ids).size, ids.length, `${where}: the same id twice`);
  assert.equal(all.filter(({ tag }) => tag === "h1").length, 1, where);
  for (const element of all) {
    const say = `${where}: ${element.tag} ${element.id} ${element.textContent.slice(0, 40)}`;
    assert.ok(known.includes(element.tag), say);
    if (["button", "a", "h1", "h2", "h3", "summary", "legend", "label"].includes(element.tag)) assert.ok(element.textContent.trim(), say);
    if (["input", "textarea"].includes(element.tag)) {
      assert.ok(all.some((label) => label.tag === "label" && label.getAttribute("for") === element.id), say);
    }
    const hint = element.getAttribute("aria-describedby");
    if (hint) assert.ok(ids.includes(hint), say);
    assert.ok(Number(element.getAttribute("tabindex") ?? 0) <= 0, say);
    assert.ok(!element.textContent.includes("undefined") && !element.textContent.includes("[object"), say);
  }
}
test("every screen can be used by keyboard and read aloud, in both languages", async () => {
  for (const languages of [["en"], ["fr"]]) {
    for (const hash of ["decide", "channels", "agents", "device"]) {
      const tab = await person(busy(), { languages, hash });
      check(tab, hash);
      const { agents, addAgent, addChannel } = languages[0] === "en" ? { addAgent: "Add an agent", addChannel: "New channel" } : { addAgent: "Ajouter un agent", addChannel: "Nouveau canal" };
      if (hash === "agents") await tab.press(addAgent);
      if (hash === "channels") await tab.press(addChannel);
      if (hash === "decide") await tab.press(languages[0] === "en" ? "Let it go" : "Laisser partir");
      check(tab, `${hash}, further`);
      assert.equal(tab.focus, hash === "device" ? tab.focus : "title");
    }
    const tab = await person(busy(), { languages, hash: "channels" });
    await tab.press("release-room");
    check(tab, "a conversation");
    for (const setup of ["link", "linked"]) check(await person(new Program({ setup }), { languages }), setup);
    const empty = new Program({ setup: "ready" });
    for (const hash of ["decide", "channels", "agents"]) check(await person(empty, { languages, hash }), `${hash}, empty`);
  }
});
