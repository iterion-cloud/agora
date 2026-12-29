# Restarting one channel

`agora-client` is an experimental Unix library, not a daemon. Use synthetic data. It takes an established group with its dedicated `Provider`, a verified log position, and a private local directory per device and channel. The host supplies the authenticated transport, directory history, signing identity and a fresh random 32-byte storage key kept outside that directory. Never share a key across stores. An existing store is opened explicitly, never recreated on a read error. When `create` fails, nothing was stored and the error gives the provider and the group back. A device that joins the same channel again needs a new directory.

## What is stored

The client locks the directory for its lifetime. Each operation reads a private working copy. A single AES-256-GCM record contains the MLS provider data, group policy and membership, pending requests, fetched entries, chain position and highest known number. The format, device and channel are authenticated.

Writes use a fresh random nonce, a new owner-only file named `state.next`, file sync, rename to `state` and directory sync. Only `state` is ever read. The next write, or the next opening, removes the `state.next` that an interrupted write left.

- **`Io`** means that the operation changed nothing in the store.
- **`Reopen`** means that the last change may not be durable, or that another directory took the place of the locked one. Drop the client and open the store again. Opening syncs the directory first.

## Sending

`queue` commits the outgoing ratchet and encrypted append together. `flush_one` sends the oldest request and removes it only after an acknowledgement. After a lost reply, the next call sends the same request, with the same identifier.

`queue` answers `Pending`:

- while a fetched entry waits for `consume`;
- until the log has been read as far as the relay announced it, so after an acknowledgement until your own note comes back;
- while a note written before the last group change waits.

To send several notes, queue them all, then flush them all.

**Keep the text of a note until it comes back in the log**, with the identifier that `queue` answered. The client does not keep the text, and an acknowledgement is only the word of the relay.

After a crash, `waiting` lists the requests still in the outbox. An identifier there that you do not know comes from the interrupted call to `queue`, and there is at most one. Once the log is read to its end, a note that neither waits nor appears there did not get through: queue its text again.

While a revoked device remains in the group, `queue` and `flush_one` answer `Group(Revoked)`. A note encrypted before the revocation is still open to that device. Remove the device first. A revocation counts here once it is consumed, so consume what was fetched before you flush.

### After a refusal

| Answer | What to do |
|---|---|
| `stale_note` | The group changed first. See below |
| `log_closed`, `entry_too_large` | `withdraw` the note |
| `malformed`, `request_reused`, or `Error::Protocol` each time | The note will not get through. Read the log to its end, then `abandon` it |
| Any other code | It concerns the account, the relay or the moment. Keep the note and try later |

`withdraw` works only when the last answer to that request was one of the first three codes. The verdict is not stored: after a restart, `flush_one` asks the relay again. `abandon` works whatever the relay said. Both take the oldest request only.

A relay recognises a retry before it answers `stale_note` or `log_closed`, so a withdrawn note is not in the log. Two cases differ. After `entry_too_large`, the note may be there if the ceiling was lowered after a lost reply. After `abandon`, it may be there, or still arrive. Read the log to its end before you queue the text again. The [message identifier](message.md) lets readers recognise a duplicate.

After `stale_note`:

1. `pull` and `consume` until the log is read to its end.
2. For each note that the change left behind, call `flush_one`, which is refused, then `withdraw`.
3. `queue` their texts again, in their original order. Newer texts come after.

## Reading

`pull` and `flush_one` negotiate the relay version, and `Error::Version` names the ones the relay speaks. `pull` also checks the connected device and fetches one page. A gap or emptied slot stops the page without partially advancing. The stored position means fetched, not accepted.

**Consume each page before you ask for the next one.** Every operation rewrites the whole state, fetched entries included.

`consume` passes one entry and the working group to the host. The host distinguishes local echoes, notes, changes, revocations and other controls. Return an error to roll back both delivery and provider updates.

**Write the text of a note inside the callback, under the number of its entry, then return `Ok`.** Once `consume` has returned, the key of that note is gone. The callback can run again for the same entry after a crash, so that write must be repeatable. Do nothing else there that cannot be repeated.

### An entry that is refused

- `Directory(Ahead)`: read the directory further, then call `consume` again. Never skip here.
- Any other refusal: call `refetch` once for that entry number, then `pull`. It goes back to the last entry that `consume` settled, so an entry altered on the way heals.
- Refused again: skip it. Return the error first, then call `consume` again with a callback that leaves the group alone and returns `Ok`, because a failed read may already have moved the ratchet. A skip is final.
- **A change that counts and that this device cannot apply has cut it off** ([frame](frame.md)). The client cannot tell it from a worthless entry of the same kind. Stop sending, tell the owner, and come back as a new device.

To refuse a note for a reason of your own, read it first, then return `Ok`.

### A relay that says `Behind`

The relay announced more than it now shows, and `queue` stays `Pending`. Try again, and tell the owner if it lasts. If the owner decides that the number was false, `refetch` drops it and believes the relay again.

## Limits

- The entire snapshot is rewritten for each transaction. This prototype uses OpenMLS memory storage internally and pins its representation to the current dependency versions.
- **No detection of an old backup.** Do not copy a live snapshot to another device or resume a stale backup.
- **No comparison of the digests that entries cite** with those of this device, although [frame](frame.md) asks for it. Two histories of one log are not reported.
- **1,000 lost notes per sender and epoch.** Beyond that many notes encrypted and never posted, or skipped by a reader, the next ones cannot be read until the group changes. Nothing tells the sender.
- **The secrets of the channel stay in the memory of the process** after the client is dropped, since OpenMLS memory storage does not erase them. Allow neither core dumps nor unencrypted swap.
- No vault, no durable application history, no resynchronisation after retention loss, no built-in TLS transport. The storage format is not a public interchange format.
