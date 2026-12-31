# Restarting one channel

`agora-client` is an experimental Unix library, not a daemon. Use synthetic data. It takes an established group with its dedicated `Provider`, a verified log position, and a private local directory per device and channel. The host supplies the authenticated [transport](transport.md), directory history, signing identity and a fresh random 32-byte storage key kept outside that directory. Never share a key across stores. An existing store is opened explicitly, never recreated on a read error. When `create` fails, nothing was stored and the error gives the provider and the group back. A device that joins the same channel again needs a new directory.

## Opening a channel

A policy names its log, so the log comes first. Draw a request, write it down, and call `make`: the relay gives the same log for the same request, however often it is asked. Sign the [policy](policy.md) that names it, call `Identity::create`, then `Client::create` with the start of the log, `Chain::start`. **Look in the log first**: when it holds a change, there is a group already, and the members of another one could not read it. `let_in_by` then names this very device, until `know_who_let_in`.

**Call `begin`, then `flush_one`, and read the log, before you let anyone in.** It signs a checkpoint, the first entry of the log. Whoever is on the access list can write, and the [first entry](daemon.md#what-surrounds-the-keepers) says whether a log is a channel. `take` answers `Pending` as long as the log is empty.

## What is stored

The client locks the directory for its lifetime. Each operation reads a private working copy. A single AES-256-GCM record contains the MLS provider data, group policy and membership, requests to send, fetched entries, chain position and highest known number. The format, device and channel are authenticated.

Writes use a fresh random nonce, a new owner-only file named `state.next`, file sync, rename to `state` and directory sync. Only `state` is ever read. The next write, or the next opening, removes the `state.next` that an interrupted write left.

- **`Io`** means that the operation changed nothing in the store, but maybe [how far the directory went](#sending).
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

`queue` commits the outgoing ratchet and the encrypted request together. `flush_one` sends the oldest request that the relay has not taken. After a lost reply, the next call sends the same request, with the same identifier. Give both the directory as you have last read it: it says who must not read this any more. **The client remembers how far it went** from every call that takes it to write or to send, even one that fails, and refuses an older one, as after a restart, until you have read it again. Each channel only knows what you gave to it: **after a restart, read the directory to its end before you send anything**. While a [restored](directory.md) directory does not count yet, nothing leaves.

**A request leaves the outbox when the log shows it, byte for byte.** An acknowledgement is only the word of the relay: if the log shows something else under that number, the request is sent again.

`queue` answers `Pending`:

- after `open`, `forget` or a request that the relay declined, until you have consumed the log as far as the next page says it goes;
- while an entry is ready for `consume`, or a change or a revocation waits for its second answer;
- until `pull` has gone as far as the relay announced, so after an acknowledgement until your own note shows;
- while a note waits that was written before the last group change, or [by another directory](#when-the-directory-is-not-the-same-any-more).

It can also refuse the text. `Group(Revoked)`: [remove a device](#removing-a-device) first. `Group(Policy)`: this account may not write in this channel. `Group(Removed)`: this device is out of the group. `Group(OlderDirectory)`: read the directory to its end. If the answer stays the same, the relay shows [less of it than before](#when-the-directory-is-not-the-same-any-more). `Group(Identity)`: the directory, as you have read it, does not have this device. `Group(Directory(Another))`: this channel was made under [another key](directory.md) of the organisation, or this is [not the directory that you gave before](#when-the-directory-is-not-the-same-any-more). Tell the owner. `Group(Directory(There))`: this directory was [restored](directory.md) and does not count yet, so read it to its end.

To send several notes, queue them all, then flush them all. `flush` does the same for the kinds of request that you name, and asks for your last word on each right before it leaves: the relay can take long over the one before.

**Keep each text on your side before you call `queue`, and until `consume` answers `Sent` for its request.** The client does not keep the text. After a crash, call `waiting` before anything else: it lists the notes still in the outbox. There is at most one identifier that you do not know, the one of the interrupted call to `queue`. Give it to that text. Then queue again, in order, each text whose request neither waits nor was `Sent`, nor was given up.

| `flush_one` answers | What to do |
|---|---|
| `Stale(request)` | A change left this note behind. Nothing was sent this time. `withdraw` it, and queue its text again before any newer one |
| `Refused` with `stale_note` | Read the log: a change is there. The note then answers `Stale` |
| `Declined(request, code)` | The relay said twice that the log is closed, or that the request is too large. Nothing is sent any more. The log may have the request already, so read on, and try to `withdraw` it after each page. If the cause is mended, queue its text again. When the relay says of the log that it is open after all, `retry` lets the same request leave: written again, it would leave a [gap](#limits) |
| `Pending` | Read on: a fetched entry may shut a device out |
| `Held` | From `flush`: your last word was no. Nothing was sent |
| `Group(Revoked)` | A note waits, and a member is revoked. [Announce the revocation, and remove the device](#removing-a-device) first |
| `Group(OlderDirectory)`, `Group(Directory(Another))` | As for `queue`: nothing leaves |
| `OtherDirectory(request)` | After `change_directory`: this request cites lines that the directory given does not have. The others would stop at it, or wait for those lines, so nothing was sent. If you have not read the directory to its end, do it: the request may then leave. Otherwise read the log on, `withdraw` the request, and write it again. If `flush_one` had answered `Misplaced` for it before, and it is a change, do not `withdraw` it: come back as a new device. `is_misplaced` says so, also after a restart |
| `Unwelcome(request)` | A device that this change or this [welcome](#letting-others-in) lets in was revoked, or removed, since. It was not sent. Read on, and `withdraw` it. If the answer is `NotWaiting`, the log has it, or another change won: `members` tells. After a welcome, an administrator removes those of its devices that are still members, so tell the owner when this device is not one. Then invite again the ones that you still want in |
| `Misplaced(request)` | The relay gave this request twice the same number, which this device has already passed: one of them has another log. Tell the owner, read on, and try to `withdraw` the request after each page. If the answer is `NotRefused`, the others may read it, and this device will never see it: `abandon` a note or an announcement, and come back as a new device for a change |
| Anything else | It concerns the account, the relay, the network or the moment. Keep the request and try later. A refusal for good first comes this way, as `Refused` or `Protocol`: call `flush_one` once more before you close the store, since only two answers in a row confirm it |

`withdraw` works only in the cases above. Except for `Stale`, it follows the last answers of `flush_one` for that request, which are not stored: after a restart, call it again. It answers `Pending` until the log, read since then, has shown that it does not have the request, and `NotWaiting` when the log had it, or when the change of someone else counted first.

When a note never gets through, `abandon` gives it up whatever the relay said. It also lets go of an announcement, and `announce` then signs another one. **Write down that the text is given up before you call it**, and call it again after a crash if the note still waits.

**`dropped` lists the notes that this device let go, and why**, by one of these two calls or because the log has them where they count for nobody. Each stays there until you call `know_dropped`, once you have written it down. So a crash in between loses nothing: before you queue anything, go through that list.

`withdraw` and `abandon` only stop sending a note: it may be in the log already, or still arrive, and `consume` then answers `Sent`. The [message identifier](message.md) lets readers recognise a duplicate.

**A note can arrive after newer ones**, when the relay did not take it as it had said. Readers open it all the same, within the [limit](#limits) below.

## Coming in

A device that is not in a channel has only its `Arrivals`. To come in:

1. If nobody expects it, or if it still waits after a day, call `ask`: it signs a request, and the members see it. **Write down that it asked**: once the log shows the request, another call signs another one, and each stays in the log.
2. Call `look` in each log that the relay lists, again and again, until it answers `Welcome`: a member lets this device in. It needs neither a place nor a key, sends nothing, and can go by the directory that you read last. `Nothing(More)` means that more is there to read. `looked` says how far that went. `keep` writes it down, and without it the next start reads the same entries again. Only `enter` sends the request of a device that asked.
3. In front of a welcome, **read the [directory](directory.md) to its end, then call `enter`**, again and again, with an empty directory and a fresh key for the new store. The one who lets this device in may have been revoked since you read it last: when the directory cannot be read, try later. `enter` sends the request, reads the log, and stops at the first welcome for this device. The new client goes by the directory that you gave, however far the change that lets this device in had read it.

| `enter` answers | What to do |
|---|---|
| `Waits(More)` | Call it again |
| `Waits(_)` | Nobody let this device in yet. Try later |
| `In { client, by }` | It is in. **Give the store its [name](#coming-in) before the client reads anything. Show the owner who let it in, `by`, and who is there, `members`**: only that author vouches for the group. Read the log to its end before you write |
| `Refused { by, why }` | This welcome lets nobody in, and the next call goes on after it. If a store is in the directory given, leave it there, and give an empty one. `Revoked`: the directory has revoked its author. `Mls("stage welcome")`: it was made with a key package that this device does not have any more. `Invitation`: what it needs has passed its retention, or its author read another log. `Identity`: the change that lets this device in does not count. The members have this device in their group all the same, until one of them removes it and invites it again: wait an hour, then `ask`. `refused` says that this device is in that state, after a restart too, until another welcome lets it in |
| `Unjudged { number, why, .. }` | `Directory(Ahead)`: read the directory further. Otherwise update the client, or tell the owner. If it stays, `skip` goes past it. Once the directory revokes its author, it is `Refused` |
| `Refused` with `unknown_log`, as an error | This account is not on the access list yet. The invitation puts it there |
| `Exists` | The directory given has the store of an earlier time in this channel. Give an empty one |
| `Authentication` | The directory given has a store under another key. After a crash, it is the one of the interrupted call: give that key. If it is lost, this device has to be removed, and invited again |

`let_in_by` names the author of the welcome again, until you call `know_who_let_in`: a crash may come before you have shown it.

**Give `enter` a directory that nothing else opens. Once the answer is `In`, drop the client, rename that directory, and `open` it there.** At a start, a store under the first name is an arrival that was cut. Give it to `enter` again, with the same key, before anything else: the answer is `In` once more, or `Refused` when the author of the welcome was revoked meanwhile. So a welcome never serves twice, and a device that was taken out does not come back by an old one.

The first call reads the log from its start, once. Nothing before the change that lets this device in can be opened.

## Letting others in

Keep the list of the devices that you want in. For those that `members` does not name:

1. Call `take` for each one. It asks the relay for a key package, checks it, puts the account on the access list of the log, and keeps the package. Called again, it goes on with the same one.
2. Call `invite` once for all of them, then `flush_one`, and read the log.
3. Once `consume` gave your change as `Control`, call `welcome`, then `flush_one`. `owes_welcome` is true until the log shows it. **Only this device can make that welcome**: until it is in the log, the others are in the group and cannot read. So call `welcome` also after every `open`, as soon as the log is read to its end: it answers nothing when none is owed.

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
| `Pending` | Read on. After `consume` settled your change, call `welcome` first. In an empty log, [`begin`](#opening-a-channel) |

`asking` names the devices that posted a request to come in, and that the directory given does not revoke. Whether to let them in is for the [policy](policy.md) and the owner. Several members see the same request, so wait up to 10 seconds, drawn at random, before you `take`.

**A device whose welcome never came is a member that reads nothing.** It happens when the device that let it in was lost or removed too early, or when a welcome is given up by `withdraw` or `abandon`. The members only see one more member. `unwelcomed` names those whose welcome this very device gave up: `remove` them at once, without waiting for them to ask. For the others:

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

**Call `pull`, then `consume` until it answers nothing. Start again as long as `pull` answers `More`.** Both `pull` and `flush_one` check the relay version and the connected device. `Error::Version` names the versions the relay speaks.

**`pull` fetches the page after the last entry settled, and `consume` takes only what the relay gave twice alike.** Neither the place of an entry nor its time is signed, and one false page would otherwise leave this device alone in its group. So each page is fetched twice, and the first `pull` that shows an entry answers `More`, or `Behind`. What differs from one answer to the next takes the place of what was held. Let no cache answer for the relay. Write between two calls if you need to: in a channel that never rests, there is always more.

`consume` takes the directory as you have read it, judges the oldest entry, applies it to the group, and gives your callback what it found:

| `Read` | Meaning |
|---|---|
| `Note(text)` | A note from another device. Write it under the number of the entry |
| `Sent` | Your own note is in the log. Mark the text of that request |
| `Control` | A signed entry that counts: see its `kind` |
| `Worthless(reason)` | It counts for nothing, for anyone, and blocks nobody. For your own note, with `PastEpoch`: nobody read it, so queue its text again. `Frame(Format)`: this client may be out of date. `LaterEpoch`, from several devices: this device may have missed a change. Tell the owner |

`ahead` names those devices, also after a restart, until a change counts here.

`consume_in` also gives the group as this entry leaves it: its policy, and its `roster`, each member with its owner. It gives the position of the log there too.

**Do your own writing inside the callback.** Once `consume` has returned, the key of that note is gone. The callback can run again for the same entry after a crash, so its writes must be repeatable. Return an error to undo everything.

An error of `consume` changes nothing. The entry stays the oldest one, and nothing leaves meanwhile:

| Answer | What to do |
|---|---|
| `Group(Directory(Ahead))`, or `There` for a [restored](directory.md) one | Read the directory to its end, then call `consume` again. If the answer stays the same, the entry cites a line that does not exist, or the relay hides it: tell the owner |
| `Stopped(Directory(Another))` | This channel was made under [another key](directory.md) of the organisation, two directories exist, or the author lies. Tell the owner. Call `consume` again once yours is mended. If yours is the right one, the owner can `skip` the entry |
| Either of these two, when `directory` names a point that yours does not have | A revocation that counted here cites [another directory](#when-the-directory-is-not-the-same-any-more). No entry is judged until it is settled: never `skip` for this |
| `Stopped(Rejected(_))` | A later version may count this change. Update the client, then call `consume` again |
| `Stopped(Removed)` | This device was removed. Tell the owner. If it should be in, it is not a new device: call [`enter`](#coming-in) again, with an empty directory and a fresh key |
| `Stopped(_)` otherwise | This device cannot open a change of the group, or was restored from an old state. Tell the owner, and come back as a new device |

**`Behind`, from `pull`, means that the relay showed or announced more than it now shows.** Try again, and tell the owner if it lasts. If the owner decides that the rest was false, `forget` drops the number announced and the entries not settled. Then `pull` again: what the log really has comes back. How far the directory went stays.

**`skip` goes past an entry without judging it, and `skip_in` lets you write that down in the same transaction. Leave it to the owner, who has to know what the entry is**: it is final, and a change or a revocation that counts for the others cuts this device off. `oldest` gives the entry to show them, with its number, kind and author. The relay must have given it twice: `skip` answers `NotWaiting` otherwise. An entry that the log does not have is for `forget`, never for `skip`. A change of this very device that is skipped is let go.

`pull` can also answer `BadPage`: the page contradicts itself, and nothing of it was kept. Ask again, and tell the owner if it lasts. `Emptied` means that an entry that this device needed has passed its retention. Ask once more. If the answer stays the same, a member has to remove this device and invite it again: it then comes in with another store.

## When the directory is not the same any more

The relay orders the directory too, and can show less of it than before, or something else. The client then answers `Group(OlderDirectory)` although you have read it to its end, or `Group(Directory(Another))`, and neither writes nor sends. When a revocation that counted cites the other one, it does not read either: it would judge the next entries otherwise than the others.

1. **Read it again from its first line**, into a new `Ledger`: a server may have lagged, or you may hold the false one.
2. **If it lasts, tell the owner**, with the number and the digest that `Ledger::position` gives for yours, and those that `directory` remembers. Those of the [checkpoint](directory.md) are not enough: they do not cover the time of a line. The holder of the organisation's key can say which one is right. When `directory` names a line that yours does not have yet, the relay may only be hiding it.
3. If yours is right, `change_directory` takes it, up to the point that the owner approved, in place of the other one. **Leave it to the owner**: a device revoked only in the lines that go can read again. The revocations that cite those lines count for nothing any more, as for the other members, who passed them. `announce` then tells what the right one revokes.
4. From then on, give `consume` too no directory that goes against that point: what it takes under the false one counts here, and nowhere else.
5. What was written under the other one does not leave any more: `flush_one` answers `OtherDirectory`. A note that had already left under it may be told as `Sent`, although the others passed it: write it again if it still matters.

**When the answer stays after `change_directory`, a change that counted here cites the other directory.** This device went by it alone, and has to come back as a new device. When every member counted that change, or when the channel was made under another key of the organisation, go on in another channel: nobody can do anything here any more.

**After a false directory, this device can be alone without knowing it.** Between a revocation that it alone counted and the choice of the owner, it may have judged a change otherwise than the others. It then reads `Sent` for notes that only a device removed since can open. The sign is a change that `consume` gave as `Worthless(Revoked)` in between: come back as a new device. Without that sign, ask another member for an answer, and do the same if none comes.

## Limits

- Each page is fetched twice, and each call first checks the version and the device: count on six requests for a new page. The entire snapshot is rewritten for each transaction. This prototype uses OpenMLS memory storage internally and pins its representation to the current dependency versions.
- **A device that stays keeps its key.** Only a change that it makes itself gives it a new one.
- **An old backup is noticed only if the relay shows what came after it**, as `Stopped(NotRemembered)`. Do not copy a live snapshot to another device or resume a stale backup.
- **No comparison of the digests that entries cite** with those of this device, although [frame](frame.md) asks for it. Two histories of one log are not reported. A relay that lies twice alike can make one: this device may then be alone in its group, lose notes both ways and be told `Sent`, or end up with `Stopped(NotRemembered)`.
- **A note can be written twice when three things meet**: the answer to it was lost, the relay then lowered its ceiling below the size of that note, or the owner changed the directory, or a device that the change lets in was revoked, and the page read next came from a server that lags. The client then takes the refusal for the truth. For a change, this device ends up with `Stopped(NotRemembered)`.
- **1,000 missing notes per sender and epoch.** Beyond that many notes encrypted and never posted, or skipped by a reader, the next ones cannot be read until the group changes. A note that comes after 1,000 newer ones cannot be read either. Nothing tells the sender. So `queue` answers `Spent` once this device gave up 500 notes in a row, until the log shows a later one or the group changes: tell the owner.
- **The secrets of the channel stay in the memory of the process** after the client is dropped, since OpenMLS memory storage does not erase them. Allow neither core dumps nor unencrypted swap.
- **A welcome that this client cannot read is passed without a word**, as one in a later format. So is one that the relay twice said was emptied, even if it gives it later. The device then waits, and [asks](#letting-others-in).
- **An entry that cites a line that nobody has stops everyone**, newcomers included, until the owner of each device lets it pass. Whoever may write in the log can post one, and it bears the name of its device. It is not told apart by its signature alone: under a false directory, that would hide true entries without a word.
- **The relay can show an old request to come in again.** An administrator then removes a device that is well, and it comes back by its new invitation.
- **A member that lies can stop the others.** A change can be made so that some members cannot open it. They get `Stopped(_)`, and the entry names its author. It may count for nobody: when the others go on as if it was not there, the owner can `skip` it.
- No vault, no durable application history, no resynchronisation after retention loss. The storage format is not a public interchange format.
