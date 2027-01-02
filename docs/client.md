# Restarting one channel

`agora-client` is an experimental Unix library, not a daemon. Use synthetic data. It takes an established group with its dedicated `Provider`, a verified log position, and a private local directory per device and channel. The host supplies the rest:

- **The [directory](directory.md) of the organisation. Write it on your disk before you give it to the client, and never give less of it than you gave**, even after a restart. The client does not remember what it was given: with less, it would write to a device that was revoked. Only the owner can say that a part of it [was false](#the-directory-that-a-channel-goes-by). One copy serves every channel that was made under the same key of the organisation.
- The authenticated [transport](transport.md) and the signing identity.
- A fresh random 32-byte storage key for each store, kept outside its directory.

An existing store is opened explicitly, never recreated on a read error. When `create` fails, nothing was stored and the error gives the provider and the group back. A device that joins the same channel again needs a new directory.

## What is stored

Start each lookup with the [local profile](setup.md#local-profiles), its pinned
organisation fingerprint and the channel log. Keep a separate store and key for
each device and each admission to that group. The caller chooses the binding.
`open` authenticates the store for a device and log. It cannot tell which profile
the caller meant or whether this admission is current. The group checks its
organisation against the directory given for a send, even when two directories
share a log. Use a separate `Arrivals` store for each profile and device too.

The client locks the directory for its lifetime. Each operation reads a private working copy.
The authenticated file `state` holds the chain position, highest known number,
inbox, outbox, directory progress and invitations. It selects a single file
(`group.0` or `group.1`) containing the group and MLS provider data. Each file
uses AES-256-GCM, a fresh nonce and owner-only permissions. The group is bound
to the device, log, slot and a fresh generation recorded inside `state`.
Observing a head and fetching a page only read and update `state`.

A change to the group first writes the inactive slot and syncs the file and
directory. All commits write and sync a new `state.next`, rename it to
`state`, then sync the directory. This single rename publishes both the
tracking state and its group. Only after a successful sync can the previous
group be removed. If that sync fails, both files are kept until reopening.
A crash before the rename leaves the previous pair selected. A crash after
rename but before directory sync can leave either pair after a power loss.

Opening syncs the directory, discards `state.next`, authenticates the
manifest and its chosen group, and cleans up the unused slot. A missing,
damaged or mismatched group stops opening. No other slot is tried.
**Back up the whole directory while the client is stopped.** Restoring
`state` alone cannot restore the channel. The separate `Arrivals` store
continues to use a single encrypted record.

An existing single-file channel is read in its original format. Its first
successful write moves the group into a separate file using the same commit
protocol. An existing two-file channel with a JSON group (version 1) keeps
that image through tracking updates. The next group write publishes version 2.
**Older clients cannot reopen a channel after conversion.** Never resume an
old backup to go back to an earlier client version.

The encrypted manifest selects the encoding. An absent encoding on a group
reference means version 1. The file header must agree, and each version
has its own authenticated context. There is no fallback. Version 2 stores
the group metadata as one length-prefixed JSON field, followed by a pair
count and the provider's opaque keys and values, each length-prefixed.
Lengths in bytes and the count are unsigned 64-bit big-endian integers.
This avoids expanding byte strings into arrays of decimal numbers. Duplicate
keys, truncated fields and trailing data are errors. The relay protocol
and the provider's own representation do not change.

- **`Io`** means that the operation changed nothing in the store.
- **`Reopen`** means that the last change may not be durable. Drop the client and open the store again. Opening syncs the directory first.
- **`Replaced`** means that another directory took the place of the locked one. Find out why. Open it only if it holds the same state: an older copy must never be resumed.

## Being reachable

`Arrivals` is one more store, for the device itself: a directory and a key of its own, beside those of its channels. It keeps the private halves of the key packages by which others let this device in.

**Call `Arrivals::publish` when the device starts, then every day.** It asks the relay what is left, and makes up for what is missing: 16 packages that serve once, and one of last resort that serves when they are gone. Each one is stored before it leaves, so an interrupted call goes on with the same packages.

- The relay hands a package out for 28 days, and this device can use it for 84. A device that stays off for longer cannot be invited until it comes back: after 14 to 28 days, since its last package may already have been 14 days old.
- The package of last resort is replaced after 14 days. The one before still opens a welcome until its own end.
- If this store is lost, the packages that the relay still has open nothing: come back as a new device.
- Anyone in the organisation can use up the packages of a device. It keeps 64 at most: beyond that, only the one of last resort serves.
- **The clock of the device must be right.** More than an hour ahead, its packages are refused, and those who invite it use them up one by one. 84 days ahead, `publish` erases the private halves, while the relay still hands the packages out.

## Sending

`queue` commits the outgoing ratchet and the encrypted request together. `flush_one` sends the oldest request that the relay has not taken. After a lost reply, the request stays queued with the same identifier. Give both the directory as you have last read it: it says who must not read this any more. **After a restart, read it to its end before you send anything.** While a [restored](directory.md) directory does not count yet, nothing leaves.

**Confirm a request only when the log shows it, byte for byte.** An acknowledgement tells you where to look. If the log shows something else under that number, the request can be sent again.

Before any [retry](daemon.md#sending-again), check that sending is still allowed.
After a change of audience or a stop, read the directory, home and channel first.
Complete an already valid send without posting it again. Keep an ambiguous attempt
pending. If the old note is invalid, follow the withdrawal rules below and check
the audience and approval again before queuing it. Retrying an append uses the
same request identifier and bytes. Encrypting the same [message](message.md) again
in the same channel keeps its author and message identifier and takes a fresh
request identifier. An edit takes a fresh message identifier.

`queue` answers `Pending` in any of these cases.

- After `open`, `forget`, `Behind` or a request that the relay declined, you still need to settle through the end announced by the first page that no longer lags.
- You have yet to settle through the highest number reported by a [wait](#reading) to this client.
- An entry is ready for `consume`, or a change or a revocation waits for its second answer.
- `pull` has yet to reach the number the relay announced, for instance after an acknowledgement while your own note has yet to show.
- A note waits that was written before the last group change.

It can also refuse the text. `Group(Revoked)`: [remove a device](#removing-a-device) first. `Group(Policy)`: this account may not write in this channel. `Group(Removed)`: this device is out of the group. `Group(Identity)`: the directory, as you have read it, does not have this device. `Group(Directory(There))`: this directory was [restored](directory.md) and does not count yet, so read it to its end. `Group(OlderDirectory)` or `Group(Directory(Another))`: this is not the directory [that the channel goes by](#the-directory-that-a-channel-goes-by).

To send several notes, queue them all, then flush them all.

For a bounded outbox, use `try_queue(id, snapshot, plaintext, capacity)` for
every note. The limit is a count of unsettled notes for this device and channel.
It applies to this call only. Lowering it leaves existing notes in place.
Control entries do not use a place. A relay acknowledgement still occupies
a place until the note is settled. `queue` itself has no limit.

- `Ok(Some(request))` means the request is stored, just as with `queue`.
- `Ok(None)` means the outbox is full, including when the limit is zero.
  The client checks the device and directory compatibility but creates
  no request. A full outbox leaves the group’s directory position unchanged. The host tracks observed directory progress with its shared `Mark`. Keep the text at the host and stop admitting more work there
  when its own capacity is reached. Continue reading and settling entries
  and flushing eligible requests. Before trying the held text again, check
  that it may still leave. A full outbox says nothing about approval.
- With a place available, the usual checks for `queue` still apply.

A host serving several devices can share a bounded `Dispatch` between them.
Use a device key that includes the local profile, and keep the text and its
order recoverable at the source. Stop admitting when `push` returns the item.
Let a device finish reading and check its oldest item with `front` before it
calls `take`. Only `take` claims one of the writers. A ready device can pass
a busy one, and there is at most one assignment per device. The host must give
each ready device a turn. An entire queue of busy devices can still hold up
the source.

Drop the queue lock before doing I/O. If no request was created, `defer` can
return the item ahead of later work for the same device. If the queue filled
meanwhile, the caller keeps the item and its assignment. Waiting for space
can deadlock if all writers are held. Let the client make progress and retry
that same item under the assignment, checking permission again. Alternatively
rebuild the queue in durable order before letting any device pass its older
work. Once a request is stored, track it and finish the assignment when done
writing. Release the writer before waiting for the echo. Admission grants no
permission to send. Check the destination and current audience before sending.
The queue is in memory. Reconcile requests on restart as described below.

**Keep each text on your side before you call `queue` or `try_queue`, together with the directory position you supplied.** The client does not keep the text.
After a crash, call `waiting` before anything else. It lists the notes still in
the outbox. There is at most one identifier that you do not know, the one of
the interrupted call. Give it to that text. After reconciliation and approval,
queue again, in order, each text whose request neither waits nor was `Sent`,
nor was given up.

**Once `consume` answers `Sent` for its request, mark the text, and keep it with that position for as long as you show it.** `Sent` says that it is in the log, not that someone read it. If the directory turns out to be false, even weeks later, [that position tells whether anyone did](#the-directory-that-a-channel-goes-by).

| `flush_one` answers | What to do |
|---|---|
| `Stale(request)` | A change left this note behind. Nothing was sent this time. `withdraw` it. After checking that the text may still leave, queue it again before any newer one |
| `Refused` with `stale_note` | Read the log: a change is there. The note then answers `Stale` |
| `Declined(request, code)` | The relay said twice that the log is closed, or that the request is too large. Nothing is sent any more. The log may have the request already, so read on, and try to `withdraw` it after each page. If the cause is mended, queue its text again |
| `Pending` | Read on. A fetched entry may shut a device out, or the client still needs a fresh page or entries announced by a wait |
| `Group(Revoked)` | A note waits, and a member is revoked. [Announce the revocation, and remove the device](#removing-a-device) first |
| `Group(OlderDirectory)`, `Group(Directory(Another))` | As for `queue`: nothing leaves |
| `Unwelcome(request)` | A device that this change or this [welcome](#letting-others-in) lets in was revoked, or removed, since. It was not sent. Read on, and `withdraw` it. If the answer is `NotWaiting`, the log has it, or another change won: `members` tells. After a welcome, an administrator removes those of its devices that are still members, so tell the owner when this device is not one. Then invite again the ones that you still want in |
| `Misplaced(request)` | The relay gave this request twice the same number, which this device has already passed: one of them has another log. Tell the owner, read on, and try to `withdraw` the request after each page. If the answer is `NotRefused`, the others may read it, and this device will never see it: `abandon` a note or an announcement, and come back as a new device for a change |
| Anything else | It concerns the account, the relay, the network or the moment. Keep the request and try later. A refusal for good first comes this way, as `Refused` or `Protocol`: call `flush_one` once more before you close the store, since only two answers in a row confirm it |

`withdraw` works only in the cases above. Except for `Stale`, it follows the last answers of `flush_one` for that request, which are not stored: after a restart, call it again. It answers `Pending` until the log, read since then, has shown that it does not have the request, and `NotWaiting` when the log had it, or when the change of someone else counted first.

When a note never gets through, `abandon` gives it up whatever the relay said. It also lets go of an announcement, and `announce` then signs another one. **Write down that the text is given up before you call it**, and call it again after a crash if the note still waits.

`withdraw` and `abandon` only stop sending a note. It may be in the log already or still arrive. Account for each entry, but count only the first valid use of the same author and [message identifier](message.md) in this channel and profile.

**A note can arrive after newer ones**, when the relay did not take it as it had said. Readers open it all the same, within the [limit](#limits) below.

## Coming in

A device that is not in a channel has only its `Arrivals`. To come in:

1. If nobody expects it, or if it still waits after a day, call `ask`: it signs a request, and the members see it. **Write down that it asked**: once the log shows the request, another call signs another one, and each stays in the log.
2. Read the [directory](directory.md) to its end, then call `enter`, again and again, with an empty directory and a fresh key for the new store. It sends the request, reads the log, and stops at the first welcome for this device. After a crash, give the same empty directory and the same key again.

| `enter` answers | What to do |
|---|---|
| `Waits(More)` | Call it again |
| `Waits(_)` | Nobody let this device in yet. Try later |
| `In { client, by }` | It is in. **Write that down before the client reads anything**: after a crash, call `enter` again with the same directory and the same key before anything else. It gives this again if the client has not moved. Only if it answers `Waits`, and a store is there, `open` it. **Show the owner who let it in, `by`, and who is there, `members`**: only that author vouches for the group. Read the log to its end before you write |
| `Refused { by, why }` | This welcome lets nobody in, and the next call goes on after it. `Identity`: the change that lets this device in counts for nobody, so `ask` at once. `Revoked`: the directory has revoked its author. `Mls("stage welcome")`: it was made with a key package that this device does not have any more. `Invitation`: what it needs has passed its retention, or its author read another log. After these three, the members may have this device in their group all the same, until one of them removes it and invites it again: wait an hour, then `ask` |
| `Unjudged { number, why, .. }` | `Directory(Ahead)`: [the line that it cites is not there](#a-line-that-is-not-there). `Directory(Another)`: first find out [which directory is right](#the-directory-that-a-channel-goes-by). By a false one, `skip` loses a good welcome. Otherwise update the client, or tell the owner. If it stays, `skip` goes past it. Once the directory revokes its author, it is `Refused` |
| `Refused` with `unknown_log`, as an error | This account is not on the access list yet. The invitation puts it there |
| `Exists` | The directory given has the store of an earlier time in this channel. Give an empty one |
| `Authentication` | The directory given has a store under another key. After a crash, it is the one of the interrupted call: give that key. If it is lost, this device has to be removed, and invited again |

The first call reads the log from its start, once. Nothing before the change that lets this device in can be opened.

## Letting others in

Keep the list of the devices that you want in. For those that `members` does not name:

1. Call `take` for each one. It asks the relay for a key package, checks it, puts the account on the access list of the log, and keeps the package. Called again, it goes on with the same one.
2. Call `invite` once for all of them, then `flush_one`, and read the log.
3. Once `consume` gave your change as `Control`, call `welcome`, then `flush_one`. **Only this device can make that welcome**: until it is in the log, the others are in the group and cannot read. So call `welcome` also after every `open`, as soon as the log is read to its end: it answers nothing when none is owed.

Each step can be started again from the list, after a crash or after someone else changed the group first: the packages serve again as long as nobody saw their welcome.

| Answer | What to do |
|---|---|
| `Group(Invitation)` | It is in already |
| `Group(Revoked)` | It is revoked, or a member is: [remove that member](#removing-a-device) first |
| `Group(Rejected(adds))` | The [policy](policy.md) does not let this device invite that one |
| `Group(Identity)`, from `take` | The directory does not have this device, or has revoked it. Otherwise, as for the next line |
| `Group(Mls(_))`, from `take` | The relay gave a package that cannot serve, and it was not kept. Call `take` again, and tell the owner if it lasts: the clock of that device may be wrong, or a member shows a key of that package, so one device copied the other |
| `Refused` with `no_key_package` | That device has published nothing, or was off for too long |
| `Group(Mls(_))`, from `invite` | Two of these packages show the same key, so one of these devices copied the other. Invite them one at a time: `take` then refuses the package that shows a key of the group. Or a package became too old since `take`: call it again |
| `NotTaken(device)` | Call `take` for that one first. It also comes after a change that the relay dated outside the life of a package |
| `TooLarge` | Invite fewer devices at once. If one alone is too many, the group is too large for this relay |
| `Pending` | Read on. After `consume` settled your change, call `welcome` first |

`asking` names the devices that posted a request to come in, and that the directory given does not revoke. Whether to let them in is for the [policy](policy.md) and the owner. Several members see the same request, so wait up to 10 seconds, drawn at random, before you `take`.

**A device whose welcome never came is a member that reads nothing.** It happens when the device that let it in was lost or removed too early, or when a welcome is given up by `withdraw` or `abandon`. The members only see one more member. Then:

1. The device asks, and its request counts for nothing, as `Worthless(Invitation)`: it is in the group already.
2. **Do nothing when a welcome for that device follows its request, or came less than an hour before it, nor for a request that the relay dates less than an hour after the change that let that device in.** A device often asks just before its welcome, or just after when it read the log before that: it could not write there until `take` put its account on the list. The header of a welcome names its devices. A device that still waits asks again the next day.
3. For a later request, and unless that member has written something since, a device of an administrator removes it, and one of them invites it again. The others get `Group(Rejected(removes))`. **Do it once for each request, and only if no change has touched that member since**: someone else may have removed it and invited it again, and the old request says nothing about its new place.

When you remove a device, look at those that it had just let in: they may wait for a welcome that no longer comes.

An account stays on the access list of the log after its devices were removed. The list protects no content. **To keep a device out, revoke it**: removed only, it can ask again, and the relay can show an old request of it.

## Removing a device

When the directory that you give revokes a member, or the log announces it, `queue` and `flush_one` answer `Group(Revoked)` and no note leaves until that member is out: it could still open one encrypted before.

1. Call `announce`, unless it answers nothing. It signs the revocation for this log, where the others may not know of it yet. Then `flush_one`, and read the log. One announcement waits at a time, and the first one in the log is enough.
2. Once `consume` settled it, `shut_out` names the members to remove. Call `remove` for one of them, then `flush_one`, and read the log.
3. Start again until `announce` answers nothing and `shut_out` is empty.

**Read the directory often**: nothing else tells the client of a revocation before the log does. Several members learn of it at the same moment, so wait up to 10 seconds, drawn at random, then read the log again: announce or remove only what is still left to do.

**When `announce` answers `Group(Identity)` or `Group(Revoked)`, the one to remove is this very device**, by the directory or by the log. Stop: another member does it.

Every member may do so at once. The first change in the log counts. The client lets go of its own when another one won. **Compare requests to know which one did**: `consume` gives the entry of each change that counts as `Control`, and its `request` is the one that `remove` or `change_policy` gave you, or it is not. After a crash, `waiting_change` gives it again as long as the change waits.

`remove` and `change_policy` keep the signed change in the outbox, so it survives a crash. While it waits, `queue` and another change answer `Group(Pending)`. A change cannot be abandoned: its author would be cut off if it counted.

## Reading

**Call `client.observe_wait(&ready)` before deciding to send or act on a [wait](transport.md#waiting).** Give it only answers for this profile and device. It uses this channel's entry in `Ready.logs`, if any. The host handles `unavailable` separately. On a storage error hold work and retry the observation after recovery.

This saves the highest number known without advancing `position`. Even a queued
request waits for that number to be settled. **After `open`, `forget` or `Behind`,
call `pull` and settle through the end announced by the first page that no longer
lags before `flush_one`.**
A lower answer leaves the stored maximum unchanged, so every restart needs this
check, including one where the maximum already equals `position`. A wait at
52 followed by a crash and a page ending at 51 gives `Behind`. A lower wait
keeps the maximum and calls for another page. The host must settle every relevant
log before [confirming work](daemon.md#claiming-work). Neither a successful
`observe_wait` nor a `CaughtUp` page alone means that `consume` has done so.

**Call `pull`, then `consume` until it answers nothing. Start again as long as `pull` answers `More`.** Both `pull` and `flush_one` check the relay version and the connected device. `Error::Version` names the versions the relay speaks.

**`pull` fetches the page after the last entry settled, and `consume` takes only what the relay gave twice alike.** Neither the place of an entry nor its time is signed, and one false page would otherwise leave this device alone in its group. So each page is fetched twice, and the first `pull` that shows an entry answers `More`, or `Behind`. What differs from one answer to the next takes the place of what was held. Let no cache answer for the relay. Write between two calls if you need to: in a channel that never rests, there is always more.

`consume` takes the directory as you have read it, judges the oldest entry, applies it to the group, and gives your callback what it found:

| `Read` | Meaning |
|---|---|
| `Note(text)` | A note from another device. Write it under the number of the entry |
| `Sent` | Your own note is in the log. Mark the text of that request, and [keep it](#sending) |
| `Control` | A signed entry that counts: see its `kind` |
| `Worthless(reason)` | It counts for nothing, for anyone, and blocks nobody. For your own note, with `PastEpoch`: nobody read it, so queue its text again. `Frame(Format)`: this client may be out of date. `LaterEpoch`, `PastEpoch` or `Mls(_)`, for the notes of several devices, or of the only other one: this device may be alone in its group, as after a `skip` too soon. It can still read someone that a revoked device let in. Tell the owner, who asks those whose notes it cannot open whether they read its own. If they do not, [it has to come back](#the-directory-that-a-channel-goes-by), and writes again all that it wrote since the entry that was let pass |

**Do your own writing inside the callback.** Once `consume` has returned, the key of that note is gone. The callback can run again for the same entry after a crash, so its writes must be repeatable. Returning an error leaves the client unchanged. The client cannot undo writes that the host has made.

To share one restore and one commit across several notes, use
`consume_batch(ledger, limit, budget, handle)` in the same loop. It gives the
callback a nonempty vector of entries and judgements in log order, once per
call. It stops at the first unconfirmed entry and at the smaller of `limit`
and a page (256 entries). A zero limit does nothing. With a positive limit
it tries the first ready entry even on a zero budget. The elapsed time check
starts after the first group restore and runs between notes. It cannot
interrupt I/O, processing one entry, the callback or the final commit.

Only consecutive `Note` and `Sent` results share a batch. A control or a
worthless entry gets its own call. If judging a later note fails, the client
can rebuild and offer an earlier valid prefix. The failed entry remains for
a later call. A shorter batch therefore does not mean the log is caught up.
On success the client saves the group, position and fate of the requests
together. A crash before this commit can repeat the whole callback, possibly
with different batch boundaries. Deduplicate each effect by profile, log and
position. Keep the host's writes durable before accepting the batch and
respect the usual rules for a store that needs reopening.

An error of `consume` changes nothing. The entry stays the oldest one, and nothing leaves meanwhile:

| Answer | What to do |
|---|---|
| `Group(Directory(Ahead))`, or `There` for a [restored](directory.md) one | Read the directory to its end, then call `consume` again. If the answer stays the same, tell the owner. For `Ahead`, [the line that the entry cites is not there](#a-line-that-is-not-there): never `skip` it as it is |
| `Group(OlderDirectory)`, `Group(Directory(Another))` | The entry is not to blame, so never `skip` it: this is not the directory [that the channel goes by](#the-directory-that-a-channel-goes-by) |
| `Stopped(Directory(Another))` | The entry cites another directory than yours, or its author lies. Tell the owner, who finds out [which one is right](#the-directory-that-a-channel-goes-by). When yours is false, call `consume` again with the right one. When yours is right, the owner can `skip` the entry. One decision is enough for all those that cite something else at a line up to the one that was compared. The author is the one to remove and to invite again: **once, when the log is read to its end, and only if no change has touched that member since** |
| `Stopped(Rejected(_))` | A later version may count this change. Update the client, then call `consume` again |
| `Stopped(Removed)` | This device was removed. Tell the owner. If it should be in, it is not a new device: call [`enter`](#coming-in) again, with an empty directory and a fresh key |
| `Stopped(_)` otherwise | This device cannot open a change of the group, or was restored from an old state. Tell the owner, who first asks the other members about this entry. **If it stops them too, or counts for nothing, its author is the one that is alone**: the owner can `skip` it, and an administrator removes that author. If it counts for them, come back as a new device |

**`Behind`, from `pull`, means that the relay showed or announced more than it
now shows.** Keep the affected work pending. Try again with backoff and tell
the owner if it lasts. Only the owner can decide that an unconfirmed suffix
was false. Forgetting it makes acknowledged requests eligible for retry.
The settled position stays. A log ending before that position needs repair.

- For a standalone client, first reconcile any host projection that still
  needs a fetched entry. Only then call `client.forget()`.
- For a local channel managed by a [device worker](daemon.md), stop outstanding
  calls and obtain the owner's decision for the exact announced head. Call
  `worker.forget_unsettled(&mut client, &mut inbox, expected_head)`. Supply
  the channel's authoritative `Inbox` for this profile and admission. Its
  `read` must succeed at the client's exact settled position. A staged input
  awaiting client settlement gives `Pending`. Replay it with `consume` before
  fetching another page or reconsidering the owner's decision. A standalone
  `client.forget()` could erase the only copy needed for replay and would leave
  the worker's hold in place.

After checking the projection, the worker resets the client before updating
its own record. If interrupted, reopen all three stores and reconcile the hold.
When replay is impossible, follow the [projection recovery procedure](daemon.md#recovering-a-projection).
Read a fresh page and the current controls, then reconcile outstanding work
before resuming.

**`skip` goes past an entry without judging it. Leave it to the owner**: it is final, and a change or a revocation that counts for the others cuts this device off. `oldest` gives the entry to show them, with its number, kind and author. The relay must have given it twice: `skip` answers `NotWaiting` otherwise. **When it cites a line of the directory that is not there, [post one of your own first](#a-line-that-is-not-there).** Before you call it, write down the position of the directory by which the owner decided: when the right one does not have it, [this device has to come back](#the-directory-that-a-channel-goes-by). An entry that the log does not have is for `forget`, never for `skip`. A change of this very device that is skipped is let go.

`pull` can also answer `BadPage`: the page contradicts itself, and nothing of it was kept. Ask again, and tell the owner if it lasts. `Emptied` means that an entry that this device needed has passed its retention. Ask once more. If the answer stays the same, come back as a new device.

## The directory that a channel goes by

The steps below concern a disputed history under the same organisation key.
For a new directory log follow the [restore procedure](setup.md#after-a-restore).
For another organisation key follow the [new fingerprint procedure](directory.md#when-the-organisations-key-is-lost-or-stolen).

The relay orders the directory too. It can hide the end of it, as a server that lags does, or show something else to some of the devices. **A channel goes for good by the lines that decided something in it**: those that the changes and the revocations that counted cite, and those that this device cites in what it writes. `directory` names the last of them. By another directory, this device would judge the next entries otherwise than the others, so every call that writes, sends or reads refuses it:

- **`Group(OlderDirectory)`: the one that you gave ends before.** Read on, and wait: the relay hides the end, and with less, a device that was revoked could read again. If it lasts, [post a line of your own](#a-line-that-is-not-there), and read until it is there. If the answer is still the same, the line that the channel goes by will never come: do as for the next answer.
- **`Group(Directory(Another))`: the one that you gave has something else there.** Yours is false, or this channel went by a false one.

**The owner decides once, for the directory itself, never for one channel.** First read it again from its first line, into a new `Ledger`, **and keep the one on your disk meanwhile**. The new one takes its place without a word only if it has the last line that you gave: `Ledger::sight` answers `There` for that position. `follow`, in `agora-setup`, checks this for you with its [`Mark`](setup.md#sending-a-line-of-the-directory).

**Otherwise, or if the channel still refuses it, ask the owner.** Do so even when the channels accept the new one: whoever was revoked in the lines that go could read again. It is the same when your copy is lost or damaged. Nothing tells then that the relay hides a revocation, so give nothing to the client before the owner has decided.

Show them the number and the digest that `Ledger::position` gives for each, and those of `directory`, to compare with another person. Two people are rarely at the same number: take the last line of theirs, and look whether `sight` answers `There` for it in yours. The holder of the organisation's key can say which one is right. The digest of the [checkpoint](directory.md) is not enough: it does not cover the time of a line. Then give the right one to every channel:

- A channel that went by no false line goes on by itself, whatever this device was shown. **If its owner let an entry pass by the false one, it goes on too, but alone**: this device has to come back, as below.
- **The others answer `Group(Directory(Another))` from then on. Have this device removed from them, and invited again**: an administrator does it, or another device of the same person. It keeps its identifier and its keys: call [`enter`](#coming-in) with an empty directory and a fresh key. Then write again the texts that were not `Sent`, and [those that were](#sending) when the right directory does not answer `There` for their position: the others stopped at them, and went past them.

A channel that was made under [another key](directory.md) of the organisation answers `Group(Directory(Another))` too. It keeps the directory of that key.

## A line that is not there

An entry can cite a line of the directory that you do not find there. A server lags, or the relay hides that line. **Or the author of the entry has the line ready, and posts it later**: they choose what it holds, and when it comes, so they know its digest. Whoever has let the entry pass by then is alone, since the others count it.

So the owner lets it pass only after a line of your own:

1. Once you have the entry, `Ledger::blank` gives a line that counts for nothing. Write it on your disk with the number of the entry, then post it in the log of the directory. After a crash or a lost answer, post the same one again.
2. Read the directory until that very line is there, with its request. The number that the relay gave you is only its word. Once the line is there, so is all that came before it. `post`, in `agora-setup`, [does both](setup.md#sending-a-line-of-the-directory). `follow` does not tell whether it is there.
3. Call `consume` again, or `enter`. It may count the entry now, or answer `Directory(Another)`. **If it still answers `Directory(Ahead)`, the awaited line will never come**: nobody who goes by this directory counts the entry, and the owner can `skip` it.

**The digest that an entry cites goes by every line so far, and the request of yours is drawn at random.** Nobody could foretell it, so nobody has a line ready that still fits after it. That is why it has to be your own, made after the entry came. It stays in the directory for good, **and serves for this entry alone**: make another one for the next, whose author may have seen yours.

**As long as your line is not there, never let the entry pass.** When the relay refuses it, tell the owner: `volume_exceeded` lasts as long as the account, so waiting does not help.

## Limits

- Each page is fetched twice, and each call first checks the version and the device: count on six requests for a new page. The entire snapshot is rewritten for each transaction. This prototype uses OpenMLS memory storage internally and pins its representation to the current dependency versions.
- **A device that stays keeps its key.** Only a change that it makes itself gives it a new one.
- **An old backup is noticed only if the relay shows what came after it**, as `Stopped(NotRemembered)`. Do not copy a live snapshot to another device or resume a stale backup.
- **No comparison of the digests that entries cite** with those of this device, although [frame](frame.md) asks for it. Two histories of one log are not reported. A relay that lies twice alike can make one: this device may then be alone in its group, lose notes both ways and be told `Sent`, or end up with `Stopped(NotRemembered)`.
- **A note can be written twice when three things meet**: the answer to it was lost, the relay then lowered its ceiling below the size of that note, or a device that the change lets in was revoked, and the page read next came from a server that lags. The client then takes the refusal for the truth. For a change, this device ends up with `Stopped(NotRemembered)`.
- **1,000 missing notes per sender and epoch.** Beyond that many notes encrypted and never posted, or skipped by a reader, the next ones cannot be read until the group changes. A note that comes after 1,000 newer ones cannot be read either. Nothing tells the sender.
- **The secrets of the channel stay in the memory of the process** after the client is dropped, since OpenMLS memory storage does not erase them. Allow neither core dumps nor unencrypted swap.
- **A welcome that this client cannot read is passed without a word**, as one in a later format. So is one that the relay twice said was emptied, even if it gives it later. The device then waits, and [asks](#letting-others-in).
- **An entry that cites a line that nobody has stops everyone**, newcomers included, until the owner of each device lets it pass, [after a line of their own](#a-line-that-is-not-there). Whoever may write in the log can post one, and it bears the name of its device. It is not told apart by its signature alone: under a false directory, that would hide true entries without a word.
- **A relay that lies about the directory can make a device [leave a channel and come back](#the-directory-that-a-channel-goes-by).** It can cut anyone off anyway, and this shows. When it fooled every member, nobody is left to invite them again: an administrator opens another channel. When it fooled the only device of the only administrator, nobody may remove that one: its owner adds a new device to the directory, revokes that one, and any member removes it and invites the new one.
- **The relay can show an old request to come in again.** An administrator then removes a device that is well, and it comes back by its new invitation.
- **A member that lies can stop the others.** A change can be made so that some members cannot open it. They get `Stopped(_)`, and the entry names its author. It may count for nobody: when the others go on as if it was not there, the owner can `skip` it.
- No vault, no durable application history, no resynchronisation after retention loss. The storage format is not a public interchange format.

## Waiting briefly for a burst

The usual `observe_wait` loop can pull immediately. An opt-in host may call
`observe_for_batch(ready, target, max_delay)` **instead**. It records the
same head before returning. Only a fresh advance on one previously
caught-up channel with empty inbox and outbox can return a deadline.
The gap must be below the target, capped at one page. A zero delay or
target disables waiting. Multiple announced logs, any unavailable log,
a regression or the first wait after reopening or forgetting give no delay.

* On `None`, follow the normal wait result immediately. On `Some(deadline)`,
  schedule the first pull by that monotonic instant. The budget starts at
  the call and includes the time spent saving. The client never sleeps.
  Interrupt the wait for local work, another channel or a full batch.
  Keep the original deadline. A repeated or newer announcement while
  behind gives no new allowance.
* A head does not reveal what follows. Even a revocation can incur this
  delay. Use zero where that matters. Scheduling, fetching, verification
  and persistence can take longer. The separate `consume_batch` budget
  starts during processing. It does not bound delivery time.
* Do both pulls and handle controls as before. No scheduling hint confirms
  an entry or authorizes a send. Discard the timer on restart. The stored
  head still counts, and a fresh page is required before sending.

## Skipping an empty batch

`consume_batch_with_status` takes the same arguments as `consume_batch`.
A successful nonempty commit returns `Some((value, more))`. The client
checks the next entry in the same working copy. When `more` is true, try
another batch even if the previous one was short. Its first entry has been
fetched twice but may need a newer directory or stop the client. When false,
skip the final empty call and follow the progress from `pull`. A partial
page may still need another fetch. Discard this hint across a restart or
any intervening operation. It grants no permission to send.

## Profiling local work

The optional `profiling` feature records elapsed time, calls and byte counts
by stage. Call `agora_client::profile::take()` on each worker to collect and
reset its counters. They include failed attempts and contain no message,
path or identifier. Times overlap. For instance, a commit includes encoding,
encryption, writing, syncing the file, renaming and syncing the directory.
The file counters include the envelope. Encoding, decoding, encryption and
decryption count bytes of the serialized state. A group read or write includes the underlying
file operations. The commit span covers publishing the manifest and excludes
staging the group. One logical commit can therefore involve two file writes,
two file syncs and two directory syncs. An ordinary build has no counters.

To compare settling eight ready notes one by one and in a single batch
for groups of 2, 16 and 100 devices, run the following local test on an
otherwise idle filesystem. It prints one line of aggregate JSON per sample.
It excludes group creation, both fetches and the warm-up round.

```sh
cargo test --locked --release -p agora-client --features profiling --test profile -- --ignored --nocapture
```
