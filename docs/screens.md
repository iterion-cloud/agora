# The screens and their program

What the screens of [the page of a person](desk.md) and the program behind them say to each other. The screens are in `crates/agora-desk/src/screens.js`. The program is not written yet: `crates/agora-desk/tests/program.mjs` stands in for it. `node crates/agora-desk/tests/program.mjs` serves the page with it, to look at: every passphrase opens, and nothing is signed or sent.

They serve one person, on one computer, with their agents. The screen of people and a second computer are not there yet.

Everything is JSON in UTF-8. `words` is a text of the program for the person: `{"en": …, "fr": …}`. The page ignores a field that it does not know.

## What `news` gives

**The whole state, each time that something changes**, under a mark that goes forward from 1. So nothing has to be put together again after a cut.

| Field | |
|---|---|
| `setup` | `link`, then `looking`, `linked`, `founding` and `ready`. Before `ready`, the page shows nothing but the setup |
| `why` | Words that say what holds `looking` back, absent when the program does not know |
| `device` | `account`, `server`, `level` (`shared` or `own`), `token_ends` in seconds since 1970, or null |
| `agents` | `id`, `name`, `runs` (`yes`, `stopped` or `absent`), `why` (words), `home` (its log, or null), `guest` (it can be let in a channel), `settings` |
| `settings` | `path` and `text` of the file, `wrong` (words) when it cannot be read, `changed` when it is not the one that was last confirmed. The first agent writes the file when there is none; without it, `text` is empty and `changed` is false |
| `channels` | `log`, `name` (the [label](harness.md#names) that the program gives, with a suffix such as `release-room.3f2b` when two channels have the same name), `class`, `writers`, `stands` (`follows`, `warns`, `away`, `paused` or `over`), `why` (words), `by` and `members` (who). The homes are among them |
| `open` | Null, or the channel that the page has opened: `log`, the last 50 `messages`, and `more` when there are earlier ones |
| `messages` | `number`, `time`, `by` (who), `session`, `kind`, `to` (who), `text`, `reply_to`. The oldest first |
| `drafts` | `id`, `agent` (who), `channel` (a log), `kind`, `to` (who), `text`, `why`, `sources` (names of channels), `day` when a day can be given, `reply_to`, `state` (`waits`, or `released` once the person agreed), `stays` (words) that say what holds back a released one, absent when the program does not know |
| `gestures` | `id`, `goal` (`found`, `agent`, `channel` or `settings`), `name`, `steps`, `next`, `why` (words), `stopped` when a stop of the page came since the person confirmed, only for `agent` and `settings` |
| `alerts` | `words`, `channel` (a log), `owner` when it waits for a decision of the person |

- **`looking`: there is a token, and the program has not read the directory to its end.** Nobody knows yet whether an organisation lives, so the page shows no code and names no sheet. `code`, `typed` and the `show` of `found` are refused: `looking`. The person has nothing to press there. So an access that the server refuses gives `link` again, and `why` says the rest: no network, or a directory that is refused.
- **`linked`: the directory was read since this start of the program, and this device founded nothing.** The page then has the sheets that were written earlier in this setup thrown away. So `linked` is never written on the disk, and `ready` is, before the gesture that founds leaves the notebook.
- **`ready` never goes back.** It is written on the disk, and stays so after a new start, without a network, or when the relay loses the directory. So an agent can always be stopped.
- **`reply_to`** is null, or the message that this one answers: `by` (who), the first 200 signs of its `text`, and `cut` when there are more. Without `text`, the program does not have that message.
- **A draft that is released stays in the state until the message with its identifier shows in its channel.** When this computer does not see it there within a day, an alert takes its place. It says that nobody saw it leave, and that it can still leave: a stop holds it back, and it goes on with the agent. It gives the date when the person let it go. The alert goes away when the message shows, or a day after it came, also when the computer was off meanwhile. When the agent has to ask again, another draft takes its place.
- **A `kind` that the program does not know is `other`.** Its author chose the word, so the program does not pass it on.
- **Who** is `id`, `name`, `mine`, `agent`. **`name` is there only when the person gave it.** When two agents had the same one, it goes to the last, and the other has none. The name of a channel, a session and a source were chosen by someone else: the page puts a frame around them.
- **`step`, `state` and `next` are those of the notebook, which keeps the gestures under way**: `machine`, `line`, `make`, `open`, `enter` (with `who`) and `configure`; `ahead`, `asked` and `done`; `confirm`, `unlock`, `approve`, `start`, `later` and `refused`. A gesture that is done leaves the state. With `stopped`, the text to read again may be the same, word for word. The page then says that a stop came, not that this agent was stopped: a stop also reaches a gesture whose agent is not known yet. A stop from elsewhere changes the text, and says nothing here.
- **"To decide" is no field**: the page makes it of the drafts that wait, the alerts, and the gestures whose `next` is not `later`. The number beside it leaves out the alerts without `owner`: they ask for no decision. **A mark without a number stands beside it as long as there is one**, on every screen, and says so in words to a screen reader.
- **Never in the state**: a code on paper, a token, the address of an approval.
- In a channel where nobody wrote, the page says so, and proposes to write the first message.

## What `do` asks

The body is one object. The answer is `{"done": …}`, or `{"refused": {"code", "words"}}`: the page shows the words. A status 500 is a failure, with its text.

| Name | Fields | `done` holds | Refusals of its own |
|---|---|---|---|
| `link` | `server` | `address` | `address`, `founded` |
| `code` | `kind`: `organisation` or `recovery` | `code`, given once. Asked again, it is another one | `founded`, `looking` |
| `typed` | `kind`, `code` | | `paper`, `other_sheet`, `founded`, `looking` |
| `show` | `goal` or `gesture`, `lang` | `text`, `digest` | `codes`, `name_taken`, `configuration`, `gone`, `looking` |
| `confirm` | the same, and `digest` | | `changed`, with the new `text` and `digest`, and `why`; `under_way`, `full`, `configuration`, and those of `show` when the program never showed this text |
| `approve` | `gesture` | `address` | `gone` |
| `forget` | `gesture` | `left`: words that say what is done, and what may still happen | `gone` |
| `decline` | `draft` | | `gone`, `full` |
| `write` | `log`, `to`, `text`, `key` | | `not_allowed`, `text`, `key_used`, `gone`, `full` when too many messages wait to leave |
| `open` | `log`, or null | | `gone` |
| `earlier` | `log`, `before` | 50 `messages` at most, and `more` | `gone` |
| `stop` | `agent`, or nothing for all | `here` and `told` (identifiers), `failed` (`id`, `words`), `unwritten` (words) | |

- **A goal is what the person chose**, and the program makes the real one of it: `{"found": {}}`, `{"agent": {"name", "preset"}}`, `{"channel": {"name", "class", "writers", "guests"}}`, `{"settings": {"agent"}}`, `{"draft": {"id", "scope"}}`.
- **A goal is made once**, and kept from `show` to `confirm`. `found` and `channel` hold what is drawn at random, so another one would always answer `changed`.
- **No request waits for the network.** It writes, comes back within two seconds, and the rest comes with the news. The page sends one at a time. `stop` and `close` do not wait for their turn.
- **A stop makes each gesture under way for that agent ask again**: whatever its step, a gesture `agent` or `settings` gets the `next` `confirm`, and nothing more is signed for it before the person confirms again. One that was typed in a terminal goes by the home of the agent, so the gesture asks again only before the next signature.
- **A text that was shown before a stop of the page counts for nothing**, unless it was confirmed already: `confirm` answers `changed`, with a new digest, even when the words are the same. A draft is the exception.
- **`changed` says why**: `late` when ten minutes went by since the text was shown, `stopped` when a stop came, which wins over `late`. Without `why`, the text or something behind it changed. After a new start of the program, `stopped` is no longer known. `why` does not say whether the text is another one: the page has both, and says so.
- **A stop always answers `here`, `told` and `failed`.** `here`: the machine of the agent is stopped now. `told`: the others, whose home has the stop, and who stop when they read it. `failed`: the machine did not stop. So one agent may be in `failed` and in `told`, never in `here` and in another one. The page counts those that did not stop first, then those that did.
- **`unwritten` (words) says that a part of the stop could not be written.** The machines in `here` are stopped all the same, and the rest is not sure. It is absent otherwise. A status 500 means that nothing was tried.
- **`runs` is no proof that a machine stopped**: it is `stopped` as soon as the home has the stop. So as long as its machine has not said that it stopped, `why` of the agent says so, also after a new start of the program: the page shows it beside `stopped`, and lets the person stop it again. The page keeps an agent of `failed` in sight until another screen opens, or until a later stop has it in `here`.
- **`configuration` says in its words what is wrong**: the file, a preset that is not the one of the file, which holds for all the agents, or settings too long to be confirmed. `show` of `found` answers `gone` when the organisation has begun.
- **The same `confirm`, sent again after a cut, is done**, and nothing is done twice. This goes before any `changed`: also after a stop, or after ten minutes. Otherwise the page would say that nothing was signed, and a second channel would open. A gesture that a stop reached asks again by itself.
- **Without a session, what needs one answers a status 500**: `code`, `typed`, `show` and `confirm`.
- **The program that sends looks at the members of the channel again just before**: someone who came in since makes it ask once more.
- `lang` is `en` or `fr`, and the program refuses anything else. A gesture keeps its own.
- `key` is the same when the page sends the same message again after a cut: the program writes it once. The same key with another content is refused: `key_used`.
- **An address starts with `https:`**, or with `http://127.0.0.1:` for a test. The program checks it, and so does the page. It opens by a link that the person presses, never by the command line of a browser.

## What the digest covers

- **The goal that the program made, whole, and the text that was shown**, byte for byte: `Notebook::digest`. The first line of the text says the effect. The rest shows all that will be signed.
- **The page shows this text and nothing else.** It changes two things: a sign that no screen shows appears as its code, such as `[hidden sign U+200B]`, and more than three empty lines in a row, with or without the border, appear as their number, such as `[199 empty lines]`.
- **The effect is the true one of now**: for a draft of an agent that is stopped, that the message leaves once its agent starts again. A `day` that the draft does not allow is `once`, in the text and in what is signed.
- For a draft: the SHA-384 of the message that carries it, the `scope`, and the text shown.

**After the effect, the text says what the person needs to judge it. No line of someone else passes for one of the program:**

- **A line that the program did not word itself starts with `│ `**: a message, the start of the one that it answers, a setting of the file, a folder. The program says before them how many come under each title. What it adds itself between them is a title, or a note between parentheses.
- **A line of the program starts at the edge.** The page makes a block of each line, and sets back the rows that follow the first one: a long line does not look like two, whatever the width. It draws the border along all the rows of a line that starts with it: in the middle of a long one, nothing else says whose it is. So the program cuts no line.
- **The text gives the identifier of a channel beside its name**, for the one where a message goes and for each one that the agent has read: someone may call a channel `nothing`. **The name of a session is a word of its author too**: the text says that the agent chose it, as in `From: builder, in a session that it calls release-7k3q`.
- More than three empty lines in a row are one line of the program, such as `(199 empty lines)`. **A line that holds only blanks is empty.** The page and the program have the same list of them, the one of [the file of settings](config.md) and U+FFFC: a space of any width, a tab, a joiner, a mark of direction, a variation, or a sign that is blank (U+2800, U+FFFC, U+13441, U+13442, U+1D159).

| Goal | What the text says, in this order |
|---|---|
| `found` | The fingerprint of the key of the organisation, the identifier of the person, the device and whether agents run on it, the fingerprint of the recovery code, and a warning when the directory holds something else |
| `draft` | The agent and its session, the kind of the message (a note, a question or a request to act), the channel and whether it is over, whom the message is for and in which session, what it answers, how many agents have answered each other already, why the agent asks (a line for each reason), the sources, a line for each, and the scope: once, or 24 hours for this channel, these sources and this reason. Then the message that it answers, with its author and its start, and `(only its start)`, a line of the program, when it is cut. Then the message, whole |
| `settings`, and the rest of an `agent` | What the agent does now, and since when: a stopped one starts again, unless it was stopped by hand on its machine and its home does not show it yet. The text then says that these settings do not start it. Each stop and each configuration changes this line, also two in the same minute. The preset, then when the agent asks before a message leaves, by the limits that it follows. What each name of the file means, and the folders that are not there. Then what changes since the last confirmation, with `+ ` or `- ` after the border. Then all that Agora understood of the file, one setting on each line: this is what is signed |

**The page lets one second go by before "Confirm" acts**, from the moment when the text shows or changes. Otherwise the second press of two would sign a text that nobody read.

## One page at a time

`open` is one channel for the whole program, and a copy of the tab has the same session. **The page shows the channel that it opened itself.** When `open` names another one, it goes back to the list, which says so, and keeps what the person was writing. A text to sign stays where it is. A page that is loaded shows the one that is open.

## A code on paper

- The page holds it in the memory of the script and in the document, only while the person copies it. The next step takes it out of both. It never goes in `sessionStorage`, and the field where it is typed again is `autocomplete="off"`.
- **The code of the organisation lives on two sheets, in two places.** The person copies the first one from the screen, the second one from the first, and types it from the second: so one check covers both. The page offers neither to print nor to save.
- A page that is loaded again starts with new codes: nothing was signed with the others.

## What waits for a button

**An alert with `owner` waits for a decision that this version cannot take.** The page says so, and that nothing settles by itself. They are: a directory that differs from the one of another member, a directory that the relay shows anew after a restore, a member who was revoked and is still in a channel, a device that has stopped in a channel, an agent in two homes, and a token that ends soon.

Nor can the page change the passphrase, replace the recovery code, take someone out, or change the rules of a channel.

## Bounds of the tests

`task test:page` runs the scripts against a false browser: it follows the focus, the names, what is hidden and what is asked. It sees neither the layout nor the colours, and it is no screen reader.
