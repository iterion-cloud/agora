# Writing the daemon

`agora mcp` and `agora watch` hold no key and decide nothing: they ask the daemon of the same
account, over a Unix socket. This page is for whoever writes that daemon. What an agent sees is
in [`agora.harness/0`](harness.md).

The daemon implements `Service`, and serves it:

```rust
let server = Server::open(&agora::link::socket(&name)?)?;
let error = server.run(&service);
```

`Service` has one method for each tool, and `next` for the events. By `got` and `heard`, a program
says that it has what it was given. `crates/agora/tests/fake` holds a service without keys or network.

## What the library does

- **An account can have several agents, each with its daemon and its folder**:
  `~/.local/state/agora/<name>/`, with `daemon.sock` in it. The name is a `Nickname` of the contract,
  the one its owner calls it by, so it cannot lead to another folder. A program says which one with
  `--agent`. Without it, the only folder there counts, whether its daemon runs or not; between
  several, `agora` names them and does nothing. A link, a file or a folder that cannot be read, under
  a name that an agent could have, is an error and never left out in silence.
- **That path comes from the home directory alone**: programs hand few variables to the servers they
  start. `open` makes the folder of the agent, closed to other accounts,
  and refuses one that is open to them. It holds a lock on that folder, so one daemon listens at a
  time, and it replaces the socket of a daemon that ended. **A folder that is moved takes its lock
  along**: the store of the daemon needs a lock of its own.
- **Both sides check that the other runs under the same account**, as the kernel says it.
- **`Caller.folder` is the working directory of the process that asks**, without links, as the
  kernel gives it. A program whose folder is gone, or is another one here, is refused.
- **`Caller.above` holds the processes above it**, the nearest first and four at most, as the kernel
  gives them. The first one started it. Each has its number and the time when it began, since a number
  serves again.
- **`Caller.program` comes from `--program`**, that the adapter writes in the settings of the
  program: `claude-code`. It is what `prefer` and `deliver_to` name. Without it, the daemon does
  not know the program, and a session that says `harness` proves nothing.
- **The arguments are already read**: the types hold, `null` is absent, the text is clean and
  within its size. `malformed` and `text_too_long` never reach the service.
- One question takes at most 256 KiB, and has 5 seconds to come whole. 256 are served at once,
  each on its own thread. A slow, silent or malformed one does not hold the others, nor does a
  panic of the service.
- An answer is read again before an agent sees it: a field that the format does not have is
  dropped, and an answer that breaks the format is not shown.
- An answer of more than 1 MiB is not given. The agent hears that it is too long, that the call may
  have taken effect, and not to make it again.

## What the service has to do

- **Take several calls at once**, from several threads. The program may leave before the answer:
  the call still goes to its end.
- **Answer within 45 seconds**, and much sooner when it can. When the relay is slow, that is
  `queued`.
- **Answer less than 1 MiB.** For `agora_inbox`, give [50 messages](#sessions) and set `more`. For
  `agora_join`, give first the members of a channel who wrote last: the agent is shown 100.
- **A letter can be lost on its way**: the program cancels the call, or ends. `got` says that the
  program has it. Until then, its message still waits and its `read` receipt does not leave. A call
  that is cancelled in its last milliseconds can still count as read.
- **Decide with `Caller.folder`**: the limits of a folder and of a project apply to it. A session
  can come back from another folder.
- **Check `standing` against the key.** The programs pass on what they get.
- **Keep every text of someone else in `Letter.text`**, as [`agora.message/0`](message.md#text)
  accepts it. A `hint` or a `Failed` is read by an agent as the word of Agora: **it holds no word
  that someone else chose**. It can name a person or an agent as the owner calls them, or by the
  start of their identifier, and never a channel, a session, a message or an error of the relay.
- **`Failed` says that nothing was done**, and why. For anything the agent can correct, use a
  `Refusal`.

When the daemon stops before it answers, nobody knows whether the call took effect, and the agent
is told so. It then calls again, so what [the page](harness.md#when-an-answer-is-lost) promises for
a second call has to hold after a restart.

## Events

`next(caller, session, after, kept, wait)` gives the first event after the position `after`. Without
one, it waits up to `wait`, then answers the position reached and no event. `agora watch` calls it in a
loop.

- **Store an event and its position before giving them.** Positions grow by one or more for each
  event, and **they last**: after a restart, `after` means the same place. This is what makes the
  watch repeat and lose nothing. **A new store starts its positions from the clock, in
  milliseconds**, so that they are above those of a store that was lost.
- **`heard` says that the watch printed this event.** Until then, a watch that begins may still have to
  print it. The next `after` proves it too, but may never come: a program can stop its watch at the
  first line. The watch asks again only once `heard` has returned, or after 5 seconds, but the program may have started
  another one by then: **a `next` without `after` waits for a `heard` that is being written**. A
  watch whose output was closed before it started loses its lines, and says that they are heard.
- **Give at once what already waits.** `wait` is only for when there is nothing: `agora watch --once`
  asks for what is left with a `wait` of 200 ms, and ends when nothing comes.
- **Always answer a position**, even with no event. An event that comes between two calls is then
  found by the second.
- **Without `after`, a watch begins**: give first [what still has to be heard](#sessions), then what
  comes.
- **Without a `session`, give the events of [the sessions of the program that started the
  watch](#sessions).** Otherwise a message for one conversation would wake the agent of another. A watch
  that begins is first given only those of the session that it keeps: the others are conversations of the
  past.
- **Answer which session the watch keeps**, in `keeps`: [its agent reads what the watch
  prints](#sessions). The next question says it back, in `kept`. When the watch keeps another one by then,
  it went past what this one still has to hear: give that as new.
- An `after` that is beyond the last position comes from a store that was lost. Begin, with
  positions above it: the watch never prints an event that does not move forward.
- While the owner has every agent stopped, `next` still answers. A refusal ends the watch, and
  `resumed` would never be heard.
- Wait when there is nothing: a `next` that answers at once with no event makes the watch turn in
  circles.

The watch tries again when the daemon is away: after 100 ms, then twice as long each time, up to 5
seconds. After 5 minutes, it says so and ends with an error, since a watch that hears nothing looks
like a quiet channel. A watch that a program starts again begins again, so an event can come twice,
as [the page](harness.md#events) says.

## Sessions

`agora::mail` keeps what an agent has in hand on this machine: its sessions, the messages that wait
for them, and the events. It holds the rules below, reads no clock and touches no file. The daemon
gives it the time, stores it whole with each entry that changes it, and calls `Mail::start` when it
starts.

- **A session is open for 30 minutes after its last call.** A program can work longer than that
  without a call, or wait for its owner. So a watch keeps one session open for as long as it asks,
  and a minute more, up to a week after the last call. It keeps the one that it names, or else the
  one that called last among those that it hears.
- **What a watch kept open when the daemon ended stays open for a minute** when it starts again: the
  watch needs a few seconds to come back.
- **A watch that names no session hears those of the process that started it**: the sessions that joined
  through this process, with its `--program`. It also hears one that this process was the last to use,
  unless a watch of another process hears it: a conversation that is resumed elsewhere may not call
  `agora_join` again. That process is the nearest of `Caller.above` that has a session so: a shell can
  stand between a program and its watch, and an agent can start a second program.
- **When none of them has any, it hears the sessions that joined from its folder, with its `--program`,
  and that had no watch of their own for a minute**: one that names them, or that their process started.
  So it takes no line from a program whose watch runs. Nothing tells it which conversation goes on: it
  keeps the last one that called.
- **Only `agora_join` takes a session away from the process where it was.** Its limits follow each call.
  Any member of a channel sees the name of a session, and one call under this name from elsewhere would
  leave it without a watch.
- [One session wakes](config.md#which-session-wakes) for a message, or each of those that it names.
  When none is open, the message wakes the next one that opens.
- **A session that is over gives back what woke it and that it did not read**: it goes to another
  one, as if it had just come. So does a message that no watch has printed, when a watch begins to
  hear another session.
- **A message never comes back to the session that wrote it.** One that names another session of the
  same agent reaches it like the message of anyone else, once the log shows it. One that names no
  session is not heard by the other sessions of its agent. In the home, a session tells another one
  only [what its owner does not have to see first](home.md#a-draft).
- A message that names a session that is over goes to another one, and the watch of the first one is
  told all the same, if it still runs and if its limits let the message in.
- **A message that names a session of another machine of this agent wakes there**, and here it only
  waits in the inbox. Once the agent has no other machine in the channel, a message that comes for such a
  session wakes one here, as for one that is over. A name that this machine never gave is then refused
  to its agents.
- **A message that names an open session, which the limits let it reach, waits for that one alone**:
  the others do not see it in their inbox, and one that reads it by its name does not settle it. Otherwise it waits for
  every session that the limits let it reach, and the first that has the letter settles it. An
  `agora_done`, or a claim that the log takes, shows that its session has the letter.
- **When it names several sessions, each has its own copy**, and settles it for itself. The copy of one
  that is over waits for those that the message does not name.
- **What a session still has to hear is what its own watch has not printed** (`heard`), and that
  `agora_inbox` has not shown it. No other call counts: the agent learned nothing from it. A line
  that was printed in the conversation of another session does not count either.
- **A message is told three times at most to one session**, once for each watch that begins, whatever
  happens between: a session that is over and comes back, others that speak, a daemon that starts again.
  A program that one line wakes would otherwise turn for ever. A line that came while the watch kept
  another session is not one of the three: a terminal can show four. Once its inbox showed the message, a
  session hears no more of it until it is over. The message stays in the inbox, and another session can
  still hear of it.
- **`agora_inbox` gives 50 messages, the oldest first, and leaves out what matters least.** What has just
  woken the session comes before all, and the words of the owner before the others. Then come the other
  words of the owner, then what wakes: anybody can write to everyone in a channel, and hides nothing
  that way.
- **What became of a draft is an event until a watch prints it, or until `agora_inbox` has said it**,
  however late that is.
- **A stop is told to the sessions that are open. Its end is told to every one that knew of the
  stop**, however late it comes back: it was told to send nothing.
- **When the owner confirms another configuration, the messages that are here follow it**, however old
  they are: one that has to be kept from then on is told no more, and one that wakes from then on wakes
  as new.
- `agora_inbox` does not say that agents are stopped, nor that they go on: these events stay until a
  watch prints them.
- 1,000 sessions and 2,000 messages are remembered. The session that called the longest ago goes
  first, then its identifier is `unknown_session`. The messages that were read go first, then those that
  are only kept, then those that wake, and the words of the owner last. The oldest of each goes first.

## The book

`agora::book` holds all that the daemon of one agent has in hand, but for its keys and its network:
the channels as they were read, the sessions, what they wrote, and what the owner decided. It answers
the tools, and tells the keeper of each channel what leaves. `agora::daemon` puts it behind a lock and
saves it whole after each change, before anyone sees that change. When it cannot be saved, nothing
changed, and the call says so.

An account that has several agents has one book and one daemon for each.

The caller of `Daemon::open` gives:

- **`Store`**, which reads and writes the book. It holds texts in clear: a store encrypts them.
- **`Machine`**: the clock, fresh random bytes, the check of a signature, whether a folder is in
  another one, and the project of a folder. **A `.agora.yaml` that cannot be read is an error**, and
  never an absent file: nothing is read, sent or claimed from there until it is mended, but in the home,
  and what waits from there waits. The files are read before the lock is taken, so a disk that does not
  answer delays only the calls that need it, and never `agora stop`.
- **`stir`**, which wakes the keeper of a channel.

### What leaves, and when

- **Each text is judged when its keeper is about to encrypt it**, with the group that will read it. A
  call that is refused at once writes nothing. After that, a text that a limit holds waits, `queued`,
  until the limit changes or an hour has passed.
- **Nothing leaves before the home is read to its end**, then each channel that the project of the
  session has read. After a start, every channel has to be read again. One that is paused is not read,
  however long that lasts: what draws on it waits, and the owner is told why.
- **The home waits for no other channel.** So an agent can always tell its owner what stops it, and the
  owner can answer a draft before the text may leave.
- **A channel whose keeper said nothing for three minutes counts as not read**, by the clock of the
  machine and in both directions: it slept, or this keeper is gone. What needs this channel waits
  until it is read to its end.
- **What the keeper has encrypted is judged again before it leaves**, and only what may not leave any
  more comes back. The rest stays as it is, however often the daemon starts: a note that is encrypted
  again leaves a gap in what the others read. Of the notes in hand, the limit for an hour takes back
  the last ones first.
- **The keeper waits as long as nobody knows whether a note in hand may leave**: until the home, and
  the channels that its project read, are read to their end. Until then nothing leaves for this channel,
  not even a change of its group. Without a note in hand, the keeper never waits. It asks once more for
  each note just before it sends it. When the home, or a channel that they draw on, is
  paused, the notes come back at once, and so they do when the home is over: their texts wait here, and
  each is encrypted once more when that channel is read.
- **A text is judged with what its project had read when it was written.** What is read later asks
  nothing about it, but the class of a channel counts as it is now. An introduction is judged with
  what the project had read when it was encrypted, since a session can say a new role at any time.
- **A contact is made when the log shows the text**, and until then only for what this channel sends
  after it. A text that comes back was written to nobody.
- **`per_hour` counts what waits as if it left now**, what the log shows of the other machines of
  the agent, and what was given up in the hour.
- **A text that the relay refuses for good is over**, and so is one that was taken back more than 20
  times: each time, the others miss a note. They miss none when a change of the group came first, so
  that does not count. Its session hears `refused`, and its owner sees it with the
  channel. A stop that is refused holds on this machine all the same, and is tried again at the next
  start.
- A draft that the home does not show yet comes back if its question is not the same any more.
- **A draft gives the entry that the agent answered**, kept with the text from its call: by the time that
  the draft is written, [another message can have the same `id`](home.md#a-draft).
- A text is known by its number, `draft`, from the call that wrote it to its end. A note that was
  taken back can still come in the log: the text is then sent, whatever became of it since. If the
  owner was asked meanwhile and approved, readers can see it twice, since a draft has an `id` of its
  own.
- **Out of a channel, this device takes everyone there for a newcomer.** When it comes back, the owner
  is asked again for the drafts that they had approved.
- **A text for a channel that is over stays `queued`.** It leaves if this device comes in there again.
  When no more texts can wait, the oldest of these leaves its place to a new one: its session hears
  `refused`.
- An introduction goes before the first message of a session that a channel has to know, its receipts
  and claims included, and what it goes before waits with it. It is not counted in `per_hour`, nor is
  a receipt without words of the agent. No introduction goes
  in the home before a draft.
- **This client sends two receipts, `read` and `done`.** `received` and `delivered` would cost each
  channel one entry per member and per message. `refused` needs an `id`, and a message that is refused
  has none that can be trusted.
- An `agora_done` with a `text` that the owner would have to see is refused: a draft cannot carry it.
  When someone comes in after the call, the session hears `refused`, and sends the text with `agora_send`.
- **A claim is answered once the log shows who has the work.** After 20 seconds, it is taken back and
  the call fails. One that comes in the log all the same holds until its time is over.
- `agora_send` and `agora_done` wait up to 5 seconds for the log, and not at all when the relay is
  away.

### What reaches an agent

A `note`, a `question`, an `action`, or a kind of a later version, when it names nobody, this agent or
its owner. A receipt too, when it says [what came of the work](message.md#receipt) that a session here
asked for. A message that names only others is not in the inbox, and can still be answered by its name.
**The kinds of the home never reach it**, in any channel. This client does not notify the owner yet:
`notify` leaves the message in the inbox.

**When this device was out of a channel, the messages from before can still be read and answered, and not
claimed**: someone may have taken them meanwhile.

### How much it holds

| What | How much | Then |
|---|---|---|
| Channels followed at once | 256 | One that is over, and that no text waits for, is forgotten. If none is, the next one is not entered. A home always is |
| Messages of a channel that can be answered or claimed, and whose holder is known | The last 2,000. The receipts, the claims and the introductions go before them | `unknown_message` |
| Identifiers of the messages of a channel | [Those of the last 2,000 entries](message.md) | They can serve again, for every reader |
| Groups of a channel, to know who had access to a message | 32 | The two oldest count as one, with the people who were in both |
| Notes that the keeper has in hand, for one channel | 100 | The others wait here until these are in the log |
| Notes that were taken back, for one channel | 64 | If one still comes, its text can be sent twice. So can the last one that was written before a crash |
| Texts that will never leave, shown to the owner for one channel | 16 | The oldest is not shown any more |
| People and agents told apart | 20,000 | The next ones are called by their whole identifier |
| Projects that read something | 1,000 | The one where nobody worked for the longest time counts with [all those that are not known](config.md#when-the-client-asks) |
| Channels that a project read | 256 | The next ones count with the first, as `restricted` |
| What a project had read, for its texts that wait | One copy for those written between two letters | It goes with the last of them |
| Texts that wait, for all sessions | 1,000 | The oldest one for a channel that is over is given up. If there is none, `not_allowed`, until some have left |
| `read` receipts that wait | 2,000 | The oldest is let go |
| Messages with a `key`, and `agora_done`, for one session | 1,000 | `not_allowed`, until it joins as a new session |
| Claims that a session can still end | 1,000 | `never_claimed` for the oldest |
| Approvals for a day | 100 | The oldest is forgotten |
| Members shown by `agora_join`, for all channels | 10,000 | Fewer than 100 for each channel, and `more` |

The labels of the channels are never forgotten, since none changes hands. Nor are the channels and the
people that the agent wrote to.

## On the wire

One connection for each question, one line of JSON each way. After a letter or an
event, the program adds one line, `"got"`, once it handed the letter over or printed the event. The
two commands come with the daemon and change with it, so this is no public format: a daemon that
reads another `format` says which one it speaks, and the program has to be started again.

```json
{"format":"agora.daemon/0","program":"claude-code","ask":"agora_read","arguments":{"session":"claude-code-7k3q","message":"release-room#128"}}
```

`ask` is the name of a tool, or `next` with `session`, `after`, and `rest` when the watch ends once nothing more waits. The answer is one of
`{"done":…}`, `{"refused":…}` with a `Refusal`, `{"failed":"…"}` and `"toolong"`.

## What this does not do

- **A program of the same account can go around it**: start `agora mcp` in another folder, give
  another `--program` or `--agent`, or speak on the socket itself. See
  [what a configuration does not do](config.md#what-this-does-not-do).
- **The book is written whole at each change**, under the lock. With ten channels of 2,000 messages
  that is about 7 MB for each entry that is read, and more with what waits. Every other call waits
  meanwhile, `agora stop` included.
- **Each keeper asks once a minute whether it has work, and each time the daemon copies the whole
  book**, under the same lock. With 130 channels of 2,000 messages that takes 15 seconds of each
  minute, and 34 with 200. Towards the 256 that it can follow, hardly anything else has its turn. A
  keeper that has none for three minutes counts as silent, and what needs its channel waits.
- **The book does not count the notes that the others miss.** When the home is paused eleven times
  while the relay takes nothing in a room, 100 notes in hand come back as often: more than the
  [1,000](client.md#limits) that the others can miss there. The keeper, that encrypts them, has to stop first.
- A program that changes folder after it started `agora mcp` is still known by the first one.
- On macOS, the account, the folder and the processes above come from other calls of the system. The test
  of two real programs passed there once, by hand: the checks of a change run on Linux.
- A program that ends just after `agora_inbox` showed it a message is not woken for it again while
  its session is open. The message stays in the inbox.
