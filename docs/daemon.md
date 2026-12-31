# Writing the daemon

`agora mcp` and `agora watch` hold no key and decide nothing: they ask the daemon of the same
account, over a Unix socket. This page is for whoever writes that daemon. What an agent sees is
in [`agora.harness/0`](harness.md).

The daemon implements `Service` for the programs, `Owner` for [its owner](#stopping-and-looking), and
serves both:

```rust
let server = Server::open(&agora::link::socket(&name)?)?;
let error = server.run(&service, &owner);
```

`Service` has one method for each tool, and `next` for the events. By `got` and `heard`, a program
says that it has what it was given. `crates/agora/tests/fake` holds a service without keys or network.

## What the library does

- **An account can have several agents, each with its daemon and its folder**:
  `~/.local/state/agora/<name>/`, with `daemon.sock` in it. The name is a `Nickname` of the contract,
  the one its owner calls it by, so it cannot lead to another folder. A program says which one with
  `--agent`. Without it, the only folder there counts, whether its daemon runs or not; between
  several, `agora` names them and does nothing. **A folder without `setup.json` is no agent yet**: that
  file is written last. A link, a file or a folder that cannot be read, under
  a name that an agent could have, is an error and never left out in silence.
- **That path comes from the home directory alone**: programs hand few variables to the servers they
  start. `open` makes the folder of the agent, closed to other accounts,
  and refuses one that is open to them. It holds a lock on that folder, so one daemon listens at a
  time, and it replaces the socket of a daemon that ended. **Keep `Server` until the agent has ended**,
  even when `run` came back: by this lock, [`agora stop`](#stopping-and-looking) knows that it runs.
  **A folder that is moved takes its lock along**: the store of the daemon needs a lock of its own.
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
  first line. The watch asks again only once `heard` has returned, or after 5 seconds, but the program may have started
  another one by then: **a `next` without `after` waits for a `heard` that is being written**. A
  watch whose output was closed before it started loses its lines, and says that they are heard.
- **Give at once what already waits.** `wait` is only for when there is nothing: `agora watch --once`
  asks for what is left with a `wait` of 200 ms, and ends when nothing comes.
- **Always answer a position**, even with no event. An event that comes between two calls is then
  found by the second.
- **Without `after`, a watch begins**: give first what still has to be heard, then what comes.
- **Without a `session`, give the events of the sessions that this program joined from this
  folder.** Otherwise a message for one project would wake the agent of another.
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

## On the wire

One connection for each question, one line of JSON each way. After a letter or an
event, the program adds one line, `"got"`, once it handed the letter over or printed the event. The
two commands come with the daemon and change with it, so this is no public format: a daemon that
reads another `format` says which one it speaks, and the program has to be started again.

```json
{"format":"agora.daemon/0","program":"claude-code","ask":"agora_read","arguments":{"session":"release-7k3q","message":"release-room#128"}}
```

`ask` is the name of a tool, `stop` or `status` for the owner, or `next` with `session`, `after`, and `rest` when the watch ends once nothing more waits. The answer is one of
`{"done":…}`, `{"refused":…}` with a `Refusal`, `{"failed":"…"}` and `"toolong"`.

## Stopping, and looking

`agora stop` stops every agent of this account, or the one that `--agent` names. `agora status` says
where they stand. Both ask the daemons by their socket, from any folder, and never the relay. Each agent
is asked on its own, for about two seconds at most, so one that is silent, or whose disk is, does not
hold the others. The command ends with an error when the owner has something left to do. **Neither lets
an agent go on**: only a decision that the owner signs in the page does.

**An agent whose daemon runs is asked even when its `setup.json` is gone**: the daemon holds the lock of
its folder. When its socket is gone, the command says that it runs, and that nobody knows whether it
stopped.

**The order is a file, `stop`, in the folder of the agent.** The command writes it first, then asks the
daemon. The daemon takes it away once its book says that the agent is stopped, so a crash at any moment
leaves the order in one or the other. **When the account has no thread left**, the command writes the
orders of all the agents, then asks one after the other. Nothing bounds that time: a daemon that takes no
connection holds the next ones, and their order waits on the disk.

`Guard`, in `crates/agora/src/halt.rs`, stands between the keepers and the desk:

- From the moment that the daemon hears the order, **no text is written and no note leaves**, whatever the
  book or the disk does. A note that a keeper had begun to send still leaves.
- Meanwhile a thread has the desk write the stop down, by `Halts::halt`. Once it is written, the desk
  holds the notes by itself, the file goes, and the keepers that were told to wait ask again.
- When the disk refuses, the stop holds as long as the daemon runs. It is tried again, after 1 second,
  then more rarely, up to a minute, and at once when the owner asks again. `agora status` says so. When no
  thread is left to write it, the next keeper that asks tries again, within a minute.
- A daemon that starts looks at the file. If it is there, or if nobody can tell, it starts stopped.
  **It listens on its socket before it looks**, so an order is never between the two.

| `agora stop` says | What is so |
|---|---|
| `stopped` | The daemon has it, and the order is on the disk |
| `agora up` does not run | Nothing leaves. The next start is stopped, unless the disk refused the order: the command then says so |
| as long as `agora up` runs | The daemon has it, and the disk refused the order |
| NOT known to be stopped | The daemon runs, and gives no answer or lost its socket. End it: its next start is stopped |
| NOT stopped | The same, and the disk refused the order |

On a disk without locks, nobody can tell whether a daemon runs. No daemon starts there, and the answer is
`NOT known to be stopped` all the same.

`agora status` ends with an error for an agent that fell or waits for its owner, a token that has ended, a
stop that lasts only as long as `agora up` runs, an order on the disk while the agent goes on, and a folder
that nobody can read. Two things are said without an error. When the order is on the disk and the book does
not have the stop yet, the other machines of the agent do not know yet. When the agent is off, its book may
have a stop, and only its daemon reads it.

`Owner::stop` and `Owner::status` return at once: they wait for neither the disk, nor the relay, nor a
lock that a call holds meanwhile.

## The keeper of a channel

The daemon has two halves. **A keeper holds the keys of one channel**, on a thread of its own, and is
the only one that touches its [client](client.md). The desk holds the rest, for every channel, and
decides what leaves. They speak through `Desk`, in `crates/agora/src/room.rs`. A keeper never judges
a text, and the desk sees no key.

`Keeper::turn` does one whole turn and never sleeps:

1. Read the directory to its end, before anything else: nothing else tells who was revoked.
2. Say who let this device in, once. It names itself for a channel that it opened.
3. Read the log to its end. Each entry goes to `Desk::came` inside the transaction that settles it.
4. Tell the desk which notes will not leave, with `Desk::dropped`.
5. Do what the group asks: post a welcome that is owed, announce a revocation, take a device out. For
   the last two, wait up to 10 seconds first, drawn at random, and read again. **While a member is to
   be taken out, the desk is not asked and no note leaves.** Then make one change for [what the owner
   asked](#what-the-owner-asks-of-a-channel).
6. Follow the orders of `Desk::next` until it has none, then send. **Nothing is sent before the desk has
   judged all that waits**: neither after `Order::Wait`, which is no failure, nor when it had more to say
   than one turn takes.

It answers `Again`, `Wait` with the longest time to wait, or `Stop`. Without news, a log is read again
after 5 minutes. Once a minute, `Desk::has_work` tells whether the desk has something for the channel, since
what it holds back passes with time. **`Desk::next` is asked only once the log is read to its end**: a
stop could wait there.

**What stops a turn is tried again, more and more rarely, from 1 second up to 5 minutes**, or 1 minute
when the relay does not answer. What may pass on its own is told once three turns in a row ended
badly. The rest is told at once.

| `Standing` | When |
|---|---|
| `Follows` | The log is read to its end |
| `Warns` | The same, and its owner has to know something. Notes still leave |
| `Away` | No answer, a relay that stops, or a ceiling of its rate |
| `Paused` | Nothing leaves before the owner or the relay does something: the words say what stops this device |
| `Over` | This device was removed or revoked, or the channel is closed. The keeper ends |

- **`Over` is the last word on a channel**, and only `entered` opens it again. So a keeper says it once
  it is sure. When the relay says that a log is closed, the channel is `Paused`, and over once the relay
  still says so 5 minutes later. If it opens the log again before that, the channel goes on. A log that
  this account no longer sees is `Paused`. **What was over is on the disk**: after a start, a keeper says
  it first, whatever the relay answers. The notes that waited are given back before, but not to a device
  that was revoked: it reads nothing more, and one of them may have left.
- **A store that serves no more ends its keeper too**, once the owner was told: it does not open, or what
  it had still to read passed its retention. An administrator takes this device out and invites it again:
  it comes back in another store.
- **These words are those of the program, in English and in French.** Each reason is a `Words`, written in
  both languages where it is found, and the page shows the one of its reader. The same goes for
  `Control::troubles`. Neither the text of a refusal nor a name goes in them. They
  say it when a revoked device is still in the channel: no note leaves until it is out.
- **A relay that says one thing, then another, is left alone too**: after four turns in a row that ask
  for another one and settle nothing, the next one waits, as after a failure.
- **A text is encrypted again only when it has to be.** Each time leaves a gap, and beyond
  [1,000](client.md#limits) the others read nothing more until the group changes. When the relay refuses a
  note as too large, the desk hears why and does not give the text again. When it says of a note that the
  log is closed, and of the log that it is open, the same note leaves again.
- **The relay chooses how long each answer takes.** So right before each note leaves, the keeper looks at
  the directory that the process holds, and asks `Desk::may_leave`: a revocation that another keeper has
  read, a line that the relay spoke of and nobody has read yet, or a stop, holds all that has not left.
- **`Keeper::decide` does what only the owner decides**: `Forget` what the relay announced and does not
  show, `Skip` an entry, or go by the `Directory` that they approved. See
  [the client](client.md#reading). **The words say what the entry is, and what is lost by going past it.**
  It is judged once more first: when what stopped it is mended, it is read and not passed.
- **When two directories exist, or the relay shows less of it, a channel goes on being read and nothing
  leaves.** The words give the line and the digest of both: the one that this device read, and the one
  that the channel, or the entry that stops it, goes by, or else the one where the pages of the relay end.
  When a revocation that counted here goes by the other one, reading stops too, and no entry is to be
  passed for that. The owner compares them with the holder of the organisation's key and gives the right
  point. The daemon then reads the directory again from its first line, unless the one it has goes by that
  point and the relay shows all of it, and changes nothing when the relay does not show it. **To approve a
  shorter directory forgets what only the longer one held**: a device that was revoked there alone can
  read again. Every channel shares the new one, and each asks for its own decision. What was written under
  the other one is given back to the desk.
- A note given back to the desk may still come: the desk then hears `Sent`. Once, a member may have
  read it and this device never will: when the relay put it twice where this device had already read.
  The [message identifier](message.md) tells readers that it is the same one.
- **When one of those let in is revoked before their welcome leaves, it does not leave.** The keeper
  takes the others out again, since they can read nothing, or warns the owner when only an
  administrator may. It leaves alone those who came in by another change since. The welcome leaves before
  the desk is asked: nobody else can make it.
- **A member whose welcome never came is not taken out by itself**: it may only have asked between the
  change and its welcome. See [letting others in](client.md#letting-others-in).
- When several members write after a change that this device does not have, it says so and goes on. An
  entry in a format of a later version counts for nothing, and is not told.

### What surrounds the keepers

`up` runs one agent of a machine, that is in the [directory](directory.md) already. **A process calls
it once for each agent**, with a folder and a `Control` for each: they share nothing. It takes the way
to open the [vault](vault.md), where enrolment left three entries: `seed`, `key` and `token`. [The
section below](#a-device-and-its-folder) names the vault. The caller gives the fingerprint of the organisation and the log of its
directory, makes the way to the relay from the token, and calls `Control::stop` when the system asks.

| In the folder of the agent | |
|---|---|
| `vault/` | The secrets, and the key of every store below |
| `directory/<log>/` | The lines as the relay gave them twice alike, one file for each reading, with the digest of the log there. They are checked again at each start. A directory that the owner approved in the place of another one starts a new series, and the former files stay |
| `arrivals/` | The key packages by which others let this device in, and how far it looked for a welcome in each log |
| `channels/<log>/<n>/` | One store for each time that this device came in. The last one serves. Its name is `<n>.new` until `arrivals/` knows that the welcome has served |

**Hearing of what is new:**

- **One thread waits for all the logs**, the directory first: a line there wakes every keeper. A wait
  lasts about 30 seconds and names 256 logs at most: first the channels that this machine follows, then
  those whose list of members has it, where one of them may be letting it in, then the public ones. A
  channel that is new here is read every 5 seconds until the next wait names it.
- **Every minute, the relay lists the logs and says how far each one goes.** So a channel is heard all the
  same when the relay refuses to wait, when a proxy cuts what lasts, or when a wait has no room for it.
  That list comes later when there are many logs to look at, as at a first start. The owner is told after
  90 seconds without an answer.
- **What the relay announced has to be shown.** Its servers lag behind each other. The daemon keeps the
  highest number that a wait, a list or a page gave for each log. A log whose pages end before it is
  read again after 5 seconds, then more and more rarely, up to a minute. As long as those of the
  directory do, no note leaves and nobody comes in.
- **A machine that slept reads everything again**: two clocks are compared, and one of them stops
  meanwhile.

**Coming in a channel:**

- **After that list, the same thread looks for a welcome that names this device**, in each log without a
  keeper that went further. It writes down how far it looked after its first round, then every day, and as
  it stops: the next start goes on from there. Before a welcome it makes nothing and posts nothing: a log
  can be the deposit of a newcomer, or none of its business. Anyone can write in a public log, so what is
  written there causes one round every 2 seconds at most.
- **It reads the directory again in front of a welcome**: the one who lets this device in may have been
  revoked a moment before. When the directory cannot be read, it comes in later. An arrival that a crash
  cut is judged again at the next start.
- It publishes key packages at the start, then every day. When the relay refuses them, the rest goes on.
  A machine that the directory revoked says so and publishes none.
- **It never asks to come in**: no daemon shows [such a request](client.md#coming-in) to its owner yet.
  The one who invites sees who is there.

**What the owner hears and does:**

- `Control::troubles` says what keeps this machine out of a channel, or of all of them. A welcome that
  was refused stays there, after a restart too, until another one lets this device in.
- `Control::decide` brings the decision of the owner to the keeper, or to the thread above when there is
  none. **When the daemon stops first, the other end hangs up**: nobody knows, so ask again. Let go of
  what the desk needs before you wait for the answer: the one that gives it calls the desk too.
- `Control::stir` gives the desk what it calls to wake the keeper of a channel, and that returns at
  once.
- A keeper that panics is started again after a minute, or sooner with news. Its owner is told first.
  One that cannot start is tried again at each round, and `troubles` says why.
- The stores of a channel that this device left stay on the disk, with their keys.

### What the program that calls it does

[`Host`](#a-device-and-its-folder) does the first two for one device.

- **Run each agent on a thread of its own, and catch its panic**: `up` ends its keepers, then panics
  too. Start that agent again. The others hear nothing of it.
- **Stop each agent, and wait for it.** A turn ends at its next request, so a stop lasts as long as the
  one under way. Only the wait for news is left alone. It holds one of the waits that the relay allows
  to this device, for 30 seconds more: a daemon that starts again at once may be refused another one, and
  hears of news every minute meanwhile.
- **Bring a new token yourself.** The vault stays open and locked as long as `up` runs, so no other
  program can put one there: stop the agent, write `token`, and start it again.
- **Allow one thread and one open file for each channel.** Anyone in the organisation can let an agent
  in as many as they like. When the system refuses one more, the others go on.
- **Choose a folder that no other account can write in.** `up` closes those that it makes there, and
  refuses one that is open to others.
- **When the relay was restored, its directory is another log.** The daemon does not follow it by itself:
  the owner [compares it with a person](directory.md#after-a-restore), then gives it. As long as it lacks
  a line that counted in the former one, whose folder is beside it, nothing leaves and nobody comes in.
  The decision `Directory` says that it is right as it is.

| `up` answers | What to do |
|---|---|
| `Vault` | As the [vault](vault.md#what-you-have-to-do) says. `Busy`: this agent runs already |
| `Entry` | Enrolment did not end, or it is the vault of someone else |
| `Relay` | The address or the token cannot serve |
| `Directory(Damaged)` | A disk changed a file. Move the folder of that log away: the next start reads the directory again. **What only this machine remembered is lost**: a line that the relay hides now, and the decision of the owner on another directory. Compare the last line with the holder of the organisation's key |
| `Directory`, `Io` | About a folder: another program has it, others can open it, or the disk refuses. `Io` also when the system gives no thread |

`up` can also end with `Arrivals`: it could not write how far it looked, and the next start reads the
same entries again. The other values come only through `troubles`. One of them stays until the owner does
something: **a vault that came from an older copy may lack the key of `arrivals/`**. The channels go on,
and this device comes in no new one. Put the right copy of the vault back, or enrol the machine again.

### A device and its folder

An agent and the page of its owner are each a device, with a folder and a vault. `Host`, in
`crates/agora/src/host.rs`, runs one from there.

- **`~/.local/state/agora/` holds the folders of agents, and nothing else.** The folder of the page is
  elsewhere: the page locks it, and `agora stop` takes a folder that is locked there for an agent that runs.
- **The vault goes by the name of its folder**: `agent <name>`, or `page`. It is made before the relay
  has given the device its identifier.
- **The entry `token` holds the device and its token**: `{"device":…,"token":…}`. `keep_token` writes it.
  The vault of another device is refused, whatever `setup.json` says.
- **`setup.json` is written last.** It says the relay, the account, the device, the organisation and its
  directory, and holds no secret.
- `Host::open` reads it, tries the vault, and closes it again. `Host::key` gives the key of a store of the
  host. Ask for it before `Host::run`, which holds the vault until it ends.
- **A device that falls starts again**, after 5 seconds, then more rarely, up to 5 minutes. `Line` reaches
  it from one start to the next, and `Line::why` says why it fell until it runs again. Each start has a
  `Control` of its own, so ask `Line::control` each time, and ask again what was not answered.
- `approve` begins the approval of the device by its owner, at the iterion that hosts the relay.
  `Asking::page` is for the owner alone: neither for a journal nor for a command line. **What their browser
  brought is kept**: after `TooLate`, or when the server cannot be reached, call `Asking::wait` again. A
  token that another account approved is dropped.

### What the owner asks of a channel

The program of the owner runs the same `up`, with a folder and a desk of its own. By `Control`, it
opens a channel, lets devices in, takes one out and changes the rules. **It signs the policies itself**,
with the key named `authority`: neither `up` nor a keeper ever holds that key.

1. Draw a request, **write it down**, and call `make` with it and the class of the channel. It answers
   the log. The same request gives the same log, however often it is asked.
2. Write the log down. Sign the first [policy](policy.md), which names it, and ask for `Open`.
3. Ask for `Invite`, with every device that has to be in, or for `Remove`, with one that has to be out.
4. To change the policy, read the one in force with `rules`: the next one gives its digest in
   `replaces`. Sign it, write it down, and ask for `Rules`.

**`Control::ask` takes a state, not an order.** The answer is yes once the log shows that it is so:
for `Invite`, once the welcome is there too. What is so already sends nothing. So **write down each
step before you ask, and mark it once it is answered. After a crash, ask again for the one that was not
answered, and for none before it**: someone may have changed since what it had done, and asking again
would undo that. One channel makes one change at a time, in the order of the questions.

| Answer | What to do |
|---|---|
| Yes | It is so |
| `Unreachable(device)` | It has published no key package, or was [off for too long](client.md#being-reachable). Start Agora there, or ask without it. Nobody of the list came in |
| `Device(device, why)` | The same for another reason: the policy does not let it in, or the directory does not have it or revokes it |
| `Client(Group(Rejected(rule)))` | The [policy](policy.md#what-is-refused) refuses it. `replaces`: someone changed the rules first, so show the new ones and sign again. `removes`: this device may not take that one out, or it is itself. `class`: the log was made for another class |
| `Client(Exists)`, for `Open` | The log has a channel already, that this policy did not open or whose rules changed since. Make another log, with a new request |
| `Client(_)` | The relay, the store or the group refuses it |
| `Mute(device)` | It is in and reads nothing: its welcome could not leave, and this device may not take it out. An administrator does, then it can be invited again |
| `Overtaken` | The log counted none of 8 changes. Others were first each time, or the clocks are far apart. Ask again later |
| `Outside` | This device has never been in that channel. For `rules`, also when it is out |
| `Stopped(words)` | The channel cannot go on now: the words are those of `Standing`. When it is over for this device, those that it had just invited may be in without a welcome: an administrator takes them out |
| None: the other end hung up | The daemon or the keeper ended first. Nobody knows: ask for the same again |

- **After an error, the group is as it was**, except where the table says otherwise. A device may have been put on the access list
  of the log. When the same question was asked before a restart, its change can still come.
- **No answer comes as long as a signed change waits for the relay**: it could still count. `Standing`
  says what holds it.
- **A device does not take itself out**: MLS does not allow it. Whoever leaves asks an administrator. The
  last one in a channel stays there.
- **Only the device that let someone in can make the welcome.** Stopped in between, it makes it at its
  next start, without being asked.
- **Whoever opens a channel writes its first entry before anyone else can read the log**, a signed
  [checkpoint](frame.md#what-each-kind-holds). An account on the access list can write too: a guest who came
  first could have the log taken for the deposit of a newcomer. After a crash, nobody is let in before the
  log shows that entry.
- A log that was made and never opened stays empty, and is no channel for anyone.
- `Open` looks in the log first, and refuses one where a change was posted: two groups in one log could
  not read each other.
- Two programs of one owner are two devices, each with its folder. When both ask for a change at once, one
  of them is second and makes its own again.

## What is not written yet

**Which sessions are open, which one a message wakes, and what a watch that begins still has to
hear.** These rules come with the daemon, in the change that also runs them.

## What this does not do

- **`agora stop` finds an agent by its folder, and believes what stands there.** When that folder is moved
  or removed while `agora up` runs, the command no longer knows of this agent. When another folder or
  another socket stands in its place, it says `stopped`, and only the next start is. So end `agora up`
  before you move a folder. A program of the same account can do that too.
- **An order that stays on the disk stops the next start**, even when the owner let the agent go on since:
  one that the daemon did not hear, or that it could not take away. `agora status` says that it waits.
- **A program that asks to stop without end keeps the book busy.** The agent is stopped, and its other
  machines hear of it only once that program ends.
- **A second order can be lost with the machine**: when the owner let the agent go on while the first was
  being written, the file of the second goes with the first. That lasts as long as one change of the book.
- **A program of the same account can go around it**: start `agora mcp` in another folder, give
  another `--program` or `--agent`, or speak on the socket itself. See
  [what a configuration does not do](config.md#what-this-does-not-do).
- A program that changes folder after it started `agora mcp` is still known by the first one.
- On macOS, the account and the folder come from other calls of the system. That code compiles,
  and has not run yet.
- **The half of the daemon that holds the keys was never compiled for macOS.** It is behind the
  feature `daemon`, on by default, and the check from Linux leaves it out.
