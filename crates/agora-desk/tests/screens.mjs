// The screens, against the program of `program.mjs`, as a person goes through them.
import assert from "node:assert/strict";
import test from "node:test";
import { Tab, settle } from "./browser.mjs";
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
  }
  /** Takes this choice, and lets go of the others of its group. */
  pick(id) {
    const input = this.at(id);
    assert.ok(!input.attributes.has("disabled"), `${id} cannot be chosen`);
    if (input.getAttribute("type") === "radio") {
      for (const other of this.all("input")) if (other.getAttribute("name") === input.getAttribute("name")) other.ticked = false;
    }
    input.ticked = true;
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
}
async function person(program, options) {
  const tab = new Person(program, options);
  await tab.settled();
  return tab;
}
const last = (tab, name) => tab.program.asked.findLast(([asked]) => asked === name)?.[1];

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
  assert.ok(tab.screen.includes("Copy these 14 groups by hand on a first sheet"));
  assert.ok(tab.screen.includes("two different places"));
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
  assert.deepEqual(last(tab, "show"), { goal, lang: "en" });
  const [sign] = tab.all("div").filter((element) => element.getAttribute("class") === "sign");
  assert.equal(sign.childNodes.map((node) => node.textContent).join("\n"), `This message leaves.\n${text}\nlast[hidden sign U+200B] line`);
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
  assert.equal(program.state.drafts.length, 0);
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
  assert.equal(tab.note, "1 agent is stopped.");
  assert.ok(tab.notice.includes("reviewer: Agora does not run there."));
  await tab.press("My agents");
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

test("a message sent again after a cut keeps its key", async () => {
  const program = busy();
  const tab = await person(program, { hash: "channels" });
  await tab.press("release-room");
  tab.type("message", "Once");
  const send = () => (tab.all("form").at(-1).onsubmit({ preventDefault() {} }), settle());
  await send();
  const { key } = JSON.parse(tab.waits("write").body);
  await tab.cut("write");
  assert.ok(tab.notice.includes("Look whether it is done"));
  assert.equal(tab.at("message").value, "Once");
  await send();
  assert.equal(JSON.parse(tab.waits("write").body).key, key);
  await tab.settled();
  assert.equal(tab.focus, "message");
  tab.type("message", "Twice");
  await send();
  assert.notEqual(JSON.parse(tab.waits("write").body).key, key);
});

test("each failure says something, and the page goes on", async () => {
  const program = busy();
  const tab = await person(program);
  for (const [status, words] of [[500, "Agora reports a problem: no disk"], [503, "Too many connections. Try again in a moment."]]) {
    void tab.find("Decline").onclick();
    await settle();
    await tab.answer("decline", status, "no disk");
    assert.equal(tab.notice, words);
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
  for (const [next, words] of [["start", "agora up"], ["confirm", "Read again and confirm"], ["refused", "It did not work. The paper is another one."]]) {
    Object.assign(gesture, { next, why: next === "refused" ? { en: "The paper is another one.", fr: "" } : undefined });
    await tab.news();
    assert.ok(article().textContent.includes(words), words);
  }
  gesture.next = "confirm";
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
  await tab.close();
  await tab.answer("close", 200);
  assert.equal(tab.at("screen").textContent + tab.at("tabs").textContent, "");
  await tab.submit("a phrase");
  await tab.answer("unlock", 200, "token-2");
  assert.equal(tab.title, "The page is getting ready…");
  assert.ok(!tab.at("stop").shown);
});

/** What a screen reader and a keyboard need, on every screen. */
function check(tab, where) {
  const all = [...tab.at("room").all()].filter((element) => element.shown);
  const known = "div nav ul ol li main h1 h2 h3 p a button form label input textarea span strong code bdi mark article dl dt dd pre details summary fieldset legend".split(" ");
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
