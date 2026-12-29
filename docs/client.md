# Restarting one channel

`agora-client` is an experimental Unix library, not a daemon. Use synthetic data. It takes an established group with its dedicated `Provider`, a verified log position, and a private local directory per device and channel. The host supplies the authenticated transport, directory history, signing identity and a fresh random 32-byte storage key kept outside that directory. Never share a key across stores. An existing store is opened explicitly, never recreated on a read error. When `create` fails, nothing was stored and the error gives the provider and the group back. A device that joins the same channel again needs a new directory.

## What is stored

The client locks the directory for its lifetime. Each operation reads a private working copy. A single AES-256-GCM record contains the MLS provider data, group policy and membership, requests to send, fetched entries, chain position and highest known number. The format, device and channel are authenticated.

Writes use a fresh random nonce, a new owner-only file named `state.next`, file sync, rename to `state` and directory sync. Only `state` is ever read. The next write, or the next opening, removes the `state.next` that an interrupted write left.

- **`Io`** means that the operation changed nothing in the store.
- **`Reopen`** means that the last change may not be durable. Drop the client and open the store again. Opening syncs the directory first.
- **`Replaced`** means that another directory took the place of the locked one. Find out why. Open it only if it holds the same state: an older copy must never be resumed.

## Sending

`queue` commits the outgoing ratchet and the encrypted request together. `flush_one` sends the oldest request that the relay has not taken. After a lost reply, the next call sends the same request, with the same identifier.

**A request leaves the outbox when the log shows it, byte for byte.** An acknowledgement is only the word of the relay: if the log shows something else under that number, the request is sent again.

`queue` answers `Pending`:

- after `open`, until you have called `pull` once;
- while a fetched entry waits for `consume`;
- until the log has been read as far as the relay announced it, so after an acknowledgement until your own note comes back;
- while a note written before the last group change waits.

To send several notes, queue them all, then flush them all.

**Keep each text on your side before you call `queue`, and until `consume` answers `Sent` for its request.** The client does not keep the text. After a crash, call `waiting` before anything else: it lists the notes still in the outbox. There is at most one identifier that you do not know, the one of the interrupted call to `queue`. Give it to that text. Then queue again, in order, each text whose request neither waits nor was `Sent`.

| `flush_one` answers | What to do |
|---|---|
| `Stale(request)` | A change left this note behind. Nothing was sent. `withdraw` it, and queue its text again before any newer one |
| `Refused` with `stale_note` | Read the log: a change is there. The note then answers `Stale` |
| `Refused` with `log_closed` or `entry_too_large` | `withdraw` the request |
| `Pending` | Consume what was fetched: it may shut a device out |
| `Group(Revoked)` | [Remove the device](#removing-a-device) first |
| Anything else | It concerns the account, the relay, the network or the moment. Keep the note and try later |

`withdraw` works only in the cases above. For the final refusals, it follows the last answer to that request, which is not stored: after a restart, `flush_one` asks the relay again. When a note never gets through, `abandon` gives it up whatever the relay said. Both only stop sending it: the note may be in the log already, or still arrive, and `consume` then answers `Sent`. Read the log to its end before you queue the text again. The [message identifier](message.md) lets readers recognise a duplicate.

## Removing a device

Once `consume` settled a revocation, `shut_out` names the members to remove. Until they are out, `queue` answers `Group(Revoked)` and nothing but a change leaves: a note encrypted before is still open to them.

1. Call `remove` for one of them, then `flush_one`, and read the log.
2. Start again until `shut_out` is empty.

When it names this very device, `remove` answers `Group(Revoked)`: stop, another member does it.

Every member may do so at once. The first change in the log counts. The client lets go of its own when another one won.

`remove` and `change_policy` keep the signed change in the outbox, so it survives a crash. While it waits, `queue` and another change answer `Group(Pending)`. A change cannot be abandoned: its author would be cut off if it counted.

## Reading

`pull` and `flush_one` negotiate the relay version, and `Error::Version` names the ones the relay speaks. `pull` also checks the connected device and fetches one page. A gap or emptied slot stops the page without partially advancing. The stored position means fetched, not accepted. **Consume each page before you ask for the next one**, since every operation rewrites the whole state.

`consume` takes the directory as you have read it, judges the oldest entry, applies it to the group, and gives your callback what it found:

| `Read` | Meaning |
|---|---|
| `Note(text)` | A note from another device. Write it under the number of the entry |
| `Sent` | Your own note is in the log. Mark the text of that request |
| `Control` | A signed entry that counts: see its `kind` |
| `Worthless(reason)` | It counts for nothing, for anyone, and blocks nobody. `Frame(Format)`: this client may be out of date. `LaterEpoch`, from several devices: this device may have missed a change. Tell the owner |

**Do your own writing inside the callback.** Once `consume` has returned, the key of that note is gone. The callback can run again for the same entry after a crash, so its writes must be repeatable. Return an error to undo everything.

An error of `consume` changes nothing. The entry stays the oldest one, and nothing leaves meanwhile:

| Answer | What to do |
|---|---|
| `Doubtful(reason)` | Refused once. The relay may have altered it: call `refetch`, then `consume` again. Only what the relay gives twice alike is refused for good |
| `Group(Directory(Ahead))` | Read the directory to its end, then call `consume` again. If the answer stays the same, `refetch` once. Then the entry cites a line that does not exist, or the relay hides it: tell the owner |
| `Stopped(Directory(Another))` | Two directories exist, or the author lies. Tell the owner. Call `consume` again once yours is mended |
| `Stopped(Rejected(_))` | A later version may count this change. Update the client, then call `consume` again |
| `Stopped(_)` otherwise | This device was removed, cannot open a change of the group, or was restored from an old state. Tell the owner, and come back as a new device |

`refetch` asks for the same entries again and loses nothing of what was fetched. **`skip` goes past an entry without judging it. Leave it to the owner**: it is final, and a change that the others apply cuts this device off.

`pull` can fail too. `Behind` means that the relay announced more than it now shows. Try again, and tell the owner if it lasts. If the owner decides that the number was false, `forget` drops it and believes the relay again. After `Emptied`, an entry that this device needed has passed its retention: come back as a new device.

## Limits

- The entire snapshot is rewritten for each transaction. This prototype uses OpenMLS memory storage internally and pins its representation to the current dependency versions.
- **No invitation yet, and no announcement of a revocation.** The client judges those of others.
- **An old backup is noticed only if the relay shows what came after it**, as `Stopped(NotRemembered)`. Do not copy a live snapshot to another device or resume a stale backup.
- **No comparison of the digests that entries cite** with those of this device, although [frame](frame.md) asks for it. Two histories of one log are not reported.
- **1,000 lost notes per sender and epoch.** Beyond that many notes encrypted and never posted, or skipped by a reader, the next ones cannot be read until the group changes. Nothing tells the sender.
- **The secrets of the channel stay in the memory of the process** after the client is dropped, since OpenMLS memory storage does not erase them. Allow neither core dumps nor unencrypted swap.
- No vault, no durable application history, no resynchronisation after retention loss, no built-in TLS transport. The storage format is not a public interchange format.
