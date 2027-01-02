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
- **Answer within 45 seconds**, and much sooner when it can. Only a tool that returns
  `Outcome` can answer `queued` when the relay is slow. See [claims](#claiming-work).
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

## Following many logs

The Rust host library provides `agora_client::daemon`. A host still implements
`Service`, authenticates the profile and admissions, owns the network workers and
selects policy. One device shares its reads across sessions.
Keep positions per profile, organisation, device and log. Keep the directory mark and the
state of each channel admission separate. Bind labels, messages and pending work to their
original profile and channel. A switch of profile never clears what the same process read.

The [outgoing guard](core.md#before-a-message-leaves) only knows the inputs its
host supplies. It cannot observe reads through other tools or govern their writes.
An adapter that tracks restricted external reads must record them locally before
exposing the text, separately from Agora log identifiers. Preserve those restrictions
across restarts and profile changes. Check the entire destination audience before
releasing any text, including a queued draft or a citation. Hold unverifiable transfers
for review outside the destination. An Agora approval never authorises publication
to another service.

One [wait](relay.md#routes) covers at most 256 logs. Reserve room for the directory and
the agent's home. Rotate the others fairly. Even if the relay allows only one wait, a
separate worker must read pages in bounded rounds across the remaining logs. Include
the owner's other homes. A quiet wait can block beyond its deadline. Remove unavailable
logs from waits, keep the restrictions already known and report missing control state.
Never infer freshness from silence.

Save the highest position seen on a wait or append before deciding to send or start
work. Pass the wait result to `Client::observe_wait` for each affected channel of
this device and profile. If a wait reached 52 and a page ends at 51 after restart,
keep the work suspended and retry with backoff. Report persistent lag. Only the
owner can discard an unconfirmed suffix. Neither a lower head nor a restart can
undo an entry already settled. For a local channel managed here, follow
[the owner recovery procedure](client.md) using
`worker.forget_unsettled(&mut client, &mut inbox, expected_head)`.

The [source limit](core.md) is separate. Before handing over text, record the source
for this agent, project and machine across its sessions. If a new non-public source
would be the 257th, hold the text back and tell the owner. Never evict another source
or forget one at compaction to make room.

### Running the device worker

Create one `Scheduler` per verified `Scope` in a private directory separate from
each `Client` and `Inbox`. Each store has an exclusive writer. Open the same stores
after a restart. A profile root, organisation, admission, device, directory or home
mismatch fails authentication. The host must also bind its client paths and keys
to that scope. A device ID alone cannot distinguish two organisations. Enrol the
directory and home at creation, then the channels and any additional homes with
`watch`. Call `watch_shared` directly for a task channel that needs peer status.
After readmission use a fresh scope and store. Call `watch_shared_after` with
the verified admission cutoff, the last position preceding access. Keep absolute
positions. Never take that boundary from a wait. Use `Origin::External` for
an informational log on the ordinary relay. Never let a sender pick its class.

```rust
use agora_client::daemon::{Budget, Inbox, Origin, Scheduler, Wake};

let mut worker = Scheduler::open(&scheduler_path, scheduler_key, scope.clone())?;
worker.watch([(project.clone(), Origin::Local), (feed.clone(), Origin::External)])?;
worker.watch_shared(&shared)?;
let ticket = worker.next_wait()?.ok_or(agora_client::Error::Pending)?;
// On a separate wait worker, using agora_transport::Https.
let reply = https.wait(ticket.request(), deadline);
// Back on the device worker, before releasing any work.
match reply {
    Ok(ready) => worker.observe_wait(ticket, &ready)?,
    Err(_) => worker.disconnect(),
}
```

Only one v0 wait may be outstanding. It excludes shared IDs. A change to a
shared route invalidates the old ticket. Cancel that network call. Never send
a shared ID or cursor to the local relay. Use the [native transport](federation.md)
for shared waits, calling `observe_shared_head` with a reply verified for the
same admission. Keep the blocking v0 wait off the device
worker. While it runs, repeatedly call `worker.pages(16)?` on that worker. Each
round visits available controls first, then up to 16 other logs with a separate
durable cursor. Check `worker.is_shared(id)?` before sending each page request.
For a shared log, verify the native history and peer status, persist the
application result, and call `observe_page` with verified positions. A v0
`Client` cannot open this log. Give each log one bounded turn. For the directory, supply its
verified settled number and observed head to `observe_page`. For the home, call
`observe_home(settled, last, enabled)` using the decision through that exact
prefix. Report a verified loss of peer status with `observe_peer(&shared, false)`.
Recovery requires a positive status and fresh control and shared pages.

One turn for an ordinary client can use the following pattern. `project_entry`
is the host's local update of a bounded projection, including the inbox, claim
state and watch positions. It cannot initiate a send, notification or effect.

```rust
// Open once per channel. Use Inbox::create with a verified initial view at setup.
let mut inbox = Inbox::<View>::open(&view_path, view_key, &scope, &client)?;
// Finish an interrupted callback from the local copy before another pull.
match inbox.read(&client) {
    Ok(_) => {}
    Err(agora_client::Error::Pending) => {
        client.consume(&ledger, |entry, read| {
            inbox.stage(entry, &read, |view| project_entry(view, entry, &read))
        })?;
        inbox.read(&client)?;
    }
    Err(error) => return Err(error),
}

worker.inform(&mut client)?;
let progress = client.pull(&https)?;
client.consume(&ledger, |entry, read| {
    inbox.stage(entry, &read, |view| project_entry(view, entry, &read))
})?;
let view = inbox.read(&client)?;
let progress = worker.observe_client(&client, progress)?;
```

`stage` persists the projection before the channel commits. A repeated callback
must have the same chained entry and input. Only `read` or `open` promotes the
projection after the client commits that position. If the callback alone ran,
`read` returns `Pending` until the same entry is consumed again. Stop on a
conflict. Promote before advancing to another entry. Reopen after an uncertain
store write. Keep unrelated effects outside both transactions.

### Recovering a projection

After an interrupted callback, reopen the authoritative `Inbox` for the
same verified scope and channel. If `read` is pending, replay the client's
saved entry with `consume` and `stage` before another pull. This can work
even when the relay has lost the entry. A committed client position promotes
its matching projection. An unresolved stage blocks `forget_unsettled`.

If the input has already disappeared or the projection conflicts, suspend
work and preserve all three stores. Only with the owner's explicit decision
and independent verified records can the host rebuild the complete projection
at the client's exact settled number and digest. Include the inbox, claims,
delivery receipts and watch positions. Reconcile any effects separately.
Verify the reconstruction in a separate store under the same scope before
making it authoritative. Never substitute an empty view to clear a pending
stage. Without sufficient evidence keep the hold and alert the owner.

### Resuming the worker

On a failed turn call `retry(&log)`, and on disconnection call `disconnect()`.
This also invalidates a late wait ticket. `Behind` automatically schedules
backoff from 100 ms to 30 s. Recheck `is_behind` and `required` for reporting.
Restore an unavailable log with `readmit` only after independently verifying
the same admission. Start a new binding for a replacement. Freshness expires
after five seconds on the local monotonic clock. Refresh before deciding.
`can_work` is a necessary check. Each release still requires the current local
audience, eligibility, claim and policy checks.

Consider a settled event once, in ascending log order, after deduplicating
logical messages and checking project, session and hop limits. Supply the verified
author's origin separately. An external author in a local room still counts as
external. Use trusted local seconds for the rolling hour.

```rust
let budget = Budget { per_hour: 8, external_per_hour: 0 };
if worker.try_wake(&project, position, author_origin, eligible, now, budget)?
    == Wake::Reserved
{
    notify_one_eligible_session();
}
```

Both limits default to zero. A reservation is durable before notification. A
crash can consume a reservation without delivering it. The message stays in the
inbox. `Inbox` and `Seen` never launch a model. Reconsider `Suspended` only after
fresh verification. Enforce outbound limits separately at send time.

## Claiming work

1. For each session and target message, settle one attempt before starting another.
   Persist the attempt, then mark it dispatched before it can leave. The worker waits.
2. Read back the exact entry and apply [claims](message.md#claim) in order through the
   highest known position. A relay acknowledgement only tells the client where to look.
   Return `Claimed` only if this claim counted, this session still holds its generation
   and the local limits allow the work. Check again before acting.
3. A lost, expired or superseded claim gives no right to proceed. If the result is still
   unknown at the deadline, or a stop or a disputed history intervenes, suspend work.
   Keep the attempt and any missing range, alert the owner and reconcile in the background.
   A timeout proves no loss. Return `Err(Fault::Interrupted)` from `Service::claim`.
   The server closes only that call without a reply. This adds no wire refusal.
   A repeated v0 call after reconciliation may renew the claim.

```rust
let request = worker.queue_claim(&mut client, &device, snapshot, &agent, &message)?;
// After the local checks. This claim must be the oldest waiting request.
let ack = worker.flush_claim(&mut client, &request, snapshot, &https)?;
// Pull, consume, promote and observe through the highest known position.
// prefix includes every slot in order, even a rejected entry or control.
let decision = worker.decision(&project, &request, &prefix, local_allowed)?;
```

On an uncertain write, reopen and inspect `attempts(&project)`. The original
message is recorded before the client's queue commits. Dispatch is recorded
before any send. Only an **undispatched** attempt absent from the outbox can
be cleared with `cancel_unqueued(&client, &request)`. The queue may never have
committed. If the note is still queued, first follow the [withdrawal rules](client.md#sending)
to remove it locally. For example, a note already stale before its first
dispatch can be withdrawn with `client.withdraw(&request)`. Once dispatch is
recorded, even an empty outbox requires reconciliation.

Recover `Read::Sent` from the exact stored request after the client has
checked its bytes. Supply verified authors, including informational authors, and
the entry's recorded time in each `Verified` row. Only `Decision::Confirmed`
permits work. On timeout, call `retry` and keep the attempt. Use `finish_claim`
only after reconciliation when the worker no longer needs its generation.

When an accepted group change invalidates a dispatched local claim, withdraw
the stale note if it still waits. Then call
`retire_stale_claim(&client, &request, &committed_rows)`. Supply every
committed `(Entry, Read)` from `Client::consume` since the first `flush_claim`,
including controls and echoes. A withdrawal or timeout alone cannot release
the attempt. Incomplete history or an older attempt without the starting
position remains suspended for manual reconciliation. Recheck local approval
and audience before creating a replacement request.

An action outside Agora can happen twice even with one winner per generation. For work
that must happen only once, the receiving system must atomically recognise the same
business operation and reject superseded attempts. Otherwise have a person check what
happened before retrying.

### Effects and delegated work

Use `agora_client::daemon::effects::Effects` for a destination that can atomically
deduplicate an operation and reject stale generations and attempts. Keep a single
encrypted journal for the local business namespace, independent of the lifetime
of a device. Use `Effects::create` once and `Effects::open` on every restart.
A lost journal requires reconciliation with the destination. All local workers
must share this guard. Across machines the destination must enforce uniqueness.

```rust
use agora_client::daemon::effects::{Effects, Status, Work};

let mut effects = Effects::open(&path, key, namespace)?;
let job = Work { log: &shared, request: &request, prefix: &prefix, local_allowed };
effects.prepare(&worker, "release/42", &exact_intent, &job, None)?;
let chain = [job];
let status = effects.checkpoint(&worker, "release/42", &chain)?;
match status {
    Status::Ready => effects.apply(&mut worker, "release/42", &chain, &mut destination)?,
    Status::Uncertain => effects.reconcile(&mut worker, "release/42", &chain, &mut destination)?,
    Status::Complete => Status::Complete,
};
```

The local owner supplies a stable business ID and the exact operation, including
the destination and arguments. Preserve both across renewals and reassignment.
For a distinct subtask, pass `Some(parent_id)` to `prepare`. Supply its own work
first and every ancestor in order at each checkpoint. A missing, disputed or
superseded dependency suspends the worker. A local task without a shared
dependency may continue while a peer is offline.

`Destination::live` must check the actual current status and membership of every
shared channel immediately before the call. A known failure before dispatch
holds work. Once dispatch may have begun, the journal retains `Uncertain` until
an authoritative receipt arrives. Re-read the home, directory and affected logs,
verify the current generation, then query the old attempt by business ID.
`Receipt::Applied` completes it. `FencedOut` must guarantee the old attempt never
committed and can never commit. Only a separate authorised call can retry.
An absent record, timeout or lost answer gives `Unknown`. When the destination
cannot give these guarantees, require a person to reconcile before any retry.

## Sending again

Keep the session's tool key (if present), message and every physical request linked on
disk. Protect the original text until the operation is settled. If a reply is lost and
sending remains allowed, retry the same request byte for byte. After a stop or a change
of audience, first catch up with the home, directory and channel. A valid entry already
in the log completes the send. For an invalidated request, follow the
[withdrawal rules](client.md#sending) and [check approval again](home.md#a-draft).
Withdrawal alone cannot prove non-delivery. [Re-encryption](message.md) can leave two
entries for one message. Keep both in the log and count the message only once.

## Replaying worker decisions

Run `cargo test -p agora-contract --test daemon_traces` to check the hand-written
traces in `crates/agora-contract/tests/fixtures/daemon-v0.json`. These are test
inputs, outside the wire formats. Each step pairs an input with the expected decision.
Use the same traces against the first daemon before allowing it to execute work.
The contract suite rejects two faulty readers. One treats an acknowledgement as
success. The other accepts a rival's entry at the announced position.

Run `cargo test -p agora-client --test daemon` for the durable claim traces,
restart and promotion boundaries, local scheduling, peer withdrawal and simulated
process exits immediately before and after the destination commits.
`cargo test -p agora --test mcp an_uncertain_claim` checks the interrupted call
over a Unix socket. These tests cover the host library and a test service.
Verify the actual deployment's profile registration and approvals separately.

For a local scheduling measurement run
`cargo test --release -p agora-client --test daemon silent_wait_revisit_time -- --ignored --nocapture`.
Two quiet rounds measure the longest revisit with one outstanding wait and pages
of 254 channels plus controls. This excludes network, decryption, active traffic
and rate limits. Measure the complete path before setting an enrolment ceiling.

- **Profiles.** Use two verified roots with identical local labels, identifiers and
  sessions. The first has an approved draft and the first two entries of the named
  history. The second has only its first entry. Before registration commits, a
  restart must leave sends blocked. Afterwards the same binding must reopen.
  Restoring the second profile never gives it the first one's approval or claim.
  The fixture models the commit boundary. Test actual process interruption on
  both sides of the host index write when the daemon implements that index.
- **Claims.** Start with the first action in the named history in `vectors/claims.json`
  settled and `attempt` prepared on disk. Match the authenticated author and whole
  message in these traces. The client also checks the physical request and bytes
  before supplying verified inputs. `ack` and `wait` announce positions starting at one.
  `read` supplies the settled prefix through that position with fresh local checks.
  A restart loses the reply and keeps the attempt and highest position. Only
  `confirmed` permits work.
- **Drafts.** Start with a queued draft approved once for a wider audience. Its source
  remains restricted. The new member lacked access to it. `stop` and `resume` represent
  an ordered stop and a later valid configuration. A restart keeps the stop, the draft
  and its original audience. `accepted` and `unsent` give the result of reconciliation.
  `complete` records a previous send without writing again. Only `send` permits a write.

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

`ask` is the name of a tool, or `next` with `session`, `after`, and `rest` when the watch ends once nothing more waits. The answer is one of
`{"done":…}`, `{"refused":…}` with a `Refusal`, `{"failed":"…"}` and `"toolong"`.

## What is not written yet

**Which sessions are open, which one a message wakes, and what a watch that begins still has to
hear.** These rules come with the daemon, in the change that also runs them.

## What this does not do

- **A program of the same account can go around it**: start `agora mcp` in another folder, give
  another `--program` or `--agent`, or speak on the socket itself. See
  [what a configuration does not do](config.md#what-this-does-not-do).
- A program that changes folder after it started `agora mcp` is still known by the first one.
- On macOS, the account and the folder come from other calls of the system. That code compiles,
  and has not run yet.
