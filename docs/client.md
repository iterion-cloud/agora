# Restarting one channel

`agora-client` is an experimental Unix library, not a daemon. Use synthetic data. It takes an established group with its dedicated `Provider`, a verified log position, and a private local directory per device and channel. The host supplies the authenticated transport, directory history, signing identity and a fresh random 32-byte storage key kept outside that directory. Never share a key across stores. An existing store is opened explicitly, never recreated on a read error.

## Persistence boundary

The client locks the directory for its lifetime. Each operation reads a private working copy. A single AES-256-GCM record contains the MLS provider data, group policy and membership, pending requests, fetched entries, chain position and highest known number. The format, device and channel are authenticated. Writes use a fresh random nonce, a new owner-only file, file sync, same-directory rename and directory sync. If the last sync fails, reopen before proceeding. Interrupted writes can leave unused encrypted files. Only `state` is authoritative.

`queue` commits the outgoing ratchet and encrypted append together. `flush_one` sends the oldest request and removes it only after an acknowledgement. On a lost reply retry the same request, including its identifier. A refusal leaves it queued.

Three refusals are final for a note: `stale_note`, `log_closed` and `entry_too_large`. After one of them, and only then, `withdraw` drops the note so that the next one can leave. Every other refusal concerns the account, the relay or the moment: keep the note and try later. The verdict is not stored. After a restart, `flush_one` asks the relay again.

The client does not keep the text of a note. **The host keeps it until the note is acknowledged or comes back in the log.** After `stale_note`, call `pull` and `consume` up to the change, withdraw each note that it left behind, then `queue` their texts again in order. Until then `queue` answers `Pending`, so nothing newer overtakes them. A relay recognises a retry before it answers `stale_note` or `log_closed`, so the withdrawn note is not in the log. This does not hold for `entry_too_large` if the ceiling was lowered after a lost reply: read the log to its end first.

`pull` and `flush_one` negotiate the relay version, and `Error::Version` names the ones the relay speaks. `pull` also checks the connected device and fetches one page. Repeat on `More`, back off on `Behind`. A gap or emptied slot stops the page without partially advancing. The stored position means fetched, not accepted. `consume` passes one entry and working group to the host. Return an error to roll back both delivery and provider updates. The host must distinguish local echoes, notes, changes, revocations and other controls, and decide whether to skip a refused entry. To skip one, return the error first, then call `consume` again with a callback that leaves the group alone and returns `Ok`: a failed read may already have moved the ratchet. Never perform irreversible side effects in the callback. Delivery to an external application is not atomic with the local commit.

## Limits

The entire snapshot is rewritten for each transaction. This prototype uses OpenMLS memory storage internally and pins its representation to the current dependency versions. It does not provide rollback detection for old files, a vault, durable application history, automatic resynchronisation after retention loss, or a built-in TLS transport. The storage format is not a public interchange format. Do not copy a live snapshot to another device or resume a stale backup.
