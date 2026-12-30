# Writing the daemon

`agora mcp` and `agora watch` hold no key and decide nothing: they ask the daemon of the same
account, over a Unix socket. This page is for whoever writes that daemon. What an agent sees is
in [`agora.harness/0`](harness.md).

The daemon implements `Service`, and serves it:

```rust
let server = Server::open(&agora::link::socket()?)?;
let error = server.run(&service);
```

`Service` has one method for each tool, and `next` for the events. By `got` and `heard`, a program
says that it has what it was given. `crates/agora/tests/fake` holds a service without keys or network.

## What the library does

- **The socket is `~/.local/state/agora/daemon.sock`**, from the home directory alone: programs
  hand few variables to the servers they start. `open` makes its folder, closed to other accounts,
  and refuses one that is open to them. It holds a lock on that folder, so one daemon listens at a
  time, and it replaces the socket of a daemon that ended. **A folder that is moved takes its lock
  along**: the store of the daemon needs a lock of its own.
- **Both sides check that the other runs under the same account**, as the kernel says it.
- **`Caller.folder` is the working directory of the process that asks**, without links, as the
  kernel gives it. A program whose folder is gone, or is another one here, is refused.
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
- **Answer less than 1 MiB.** For `agora_inbox`, give the oldest messages and set `more`. For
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

`next(caller, session, after, wait)` gives the first event after the position `after`. Without one,
it waits up to `wait`, then answers the position reached and no event. `agora watch` calls it in a
loop.

- **Store an event and its position before giving them.** Positions grow by one or more for each
  event, and **they last**: after a restart, `after` means the same place. This is what makes the
  watch repeat and lose nothing. **A new store starts its positions from the clock, in
  milliseconds**, so that they are above those of a store that was lost.
- **`heard` says that the watch printed this event.** Until then, a watch that begins may still have to
  print it. The next `after` proves it too, but may never come: a program can stop its watch at the
  first line. The watch asks again only once `heard` has returned, but the program may have started
  another one by then: **a `next` without `after` waits for a `heard` that is being written**. A
  watch whose output was closed before it started loses its lines, and says that they are heard.
- **Always answer a position**, even with no event. An event that comes between two calls is then
  found by the second.
- **Without `after`, a watch begins**: give first [what still has to be heard](#sessions), then what
  comes.
- **Without a `session`, give the events of the sessions that this program joined from this
  folder.** Otherwise a message for one project would wake the agent of another. A watch that begins
  is first given only those of the session that it keeps: the others are conversations of the past.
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
- [One session wakes](config.md#which-session-wakes) for a message. When none is open, the message
  wakes the next one that opens.
- **A session that is over gives back what woke it and that it did not read**: it goes to another
  one, as if it had just come. So does a message that no watch has printed, when a watch begins to
  hear another session.
- A message that names a session that is over goes to another one, and the watch of the first one is
  told all the same, if it still runs.
- **A message that names an open session, which the limits let it reach, waits for that one alone**:
  the others do not see it in their inbox, and one that reads it by its name does not settle it. Otherwise it waits for
  every session that the limits let it reach, and the first that has the letter settles it. A claim
  or an `agora_done` shows that its session has the letter.
- **What a session still has to hear is what its own watch has not printed** (`heard`), and that
  `agora_inbox` has not shown it. No other call counts: the agent learned nothing from it. A line
  that was printed in the conversation of another session does not count either.
- **A message is told three times at most to a session that never looks at its inbox**, once for each
  watch that begins. A program that one line wakes would otherwise turn for ever.
- **A stop is told to the sessions that are open. Its end is told to every one that knew of the
  stop**, however late it comes back: it was told to send nothing.
- 1,000 sessions and 2,000 messages are remembered. The session that called the longest ago goes
  first, then its identifier is `unknown_session`. Messages that were read go first, then the oldest.

## On the wire

One connection for each question, one line of JSON each way. After a letter or an
event, the program adds one line, `"got"`, once it handed the letter over or printed the event. The
two commands come with the daemon and change with it, so this is no public format: a daemon that
reads another `format` says which one it speaks, and the program has to be started again.

```json
{"format":"agora.daemon/0","program":"claude-code","ask":"agora_read","arguments":{"session":"release-7k3q","message":"release-room#128"}}
```

`ask` is the name of a tool, or `next` with `session` and `after`. The answer is one of
`{"done":…}`, `{"refused":…}` with a `Refusal`, `{"failed":"…"}` and `"toolong"`.

## What this does not do

- **A program of the same account can go around it**: start `agora mcp` in another folder, give
  another `--program`, or speak on the socket itself. See
  [what a configuration does not do](config.md#what-this-does-not-do).
- A program that changes folder after it started `agora mcp` is still known by the first one.
- On macOS, the account and the folder come from other calls of the system. That code compiles,
  and has not run yet.
- A program that ends just after `agora_inbox` showed it a message is not woken for it again while
  its session is open. The message stays in the inbox.
