# The client core

`agora-core` signs and verifies data. It does not connect to a relay, persist keys or ask a person for consent. The client supplies those services and chooses a provider. `agora-awslc` supplies the draft MLS suite 0x0022. `agora-kem` isolates the native binding for deterministic path key generation. **This is experimental. Do not use sensitive data.**

## From a directory to a frame

1. Get the organisation key fingerprint from a person, independently of the relay. Initialise `Ledger` with that fingerprint and the directory log identifier.
2. Feed `Ledger::read` the entries in order. A gap stops progress. A rejected line advances the log position but grants no rights. This includes an entry that cites itself or a later number. Keep the reason: dropping such entries from the log would change the digest other clients cite. **Ask the relay twice for each page, and read only what it gives alike.** The time of a line is not signed, and one false time gives this device a digest that nobody else has.
3. For a signed [frame](frame.md), check the cited directory position with `Ledger::sight`. If the ledger is behind, read on. If the digests disagree, stop and retain both. Look up the entry device's key at that number, not at the current tip. `frame::open` checks a signature against the supplied key; it does not select or authorise that key.
4. Check the channel policy separately. A signature identifies the signing key, not permission to change the channel. For a note, `bound` checks the association with an entry only after MLS has authenticated the data.

## Writing and restoring

A person's device has an entry key and a separate authority key. An agent machine has only an entry key. The client asks the owner to confirm the exact policy, configuration or draft before using the authority key. The reader checks the seal with the contract and the authority key from the directory.

Keep the original `Append` for a retry. Signing the same bytes again can produce a different signature. Preparing a directory line checks it against a copy of the current ledger; only reading the numbered entry changes the ledger.

For a [directory restore](directory.md), retain the accepted payloads from `earlier` in order, together with the checkpoint. Replay the payloads unchanged in the new log. Rejected lines are not replayed, so log numbers can change even when the checkpoint matches. Compare checkpoints before trusting the restored history. A restored signing key is checked separately: `Pair::restore` tests that the seed and public key agree. It cannot tell whether that device still has rights.

## An exchange in memory

Give each device its own provider and storage. The creator signs the policy with the authority key. The group carries that policy in extension `0xfa60`. The invited device publishes an MLS key package, not its private key. `Identity::package` makes one that is good for 84 days, by the clock of the caller. It serves once: joining takes its private key out of the storage. The one of last resort keeps it, and can let its device in several channels. The relay hands packages out, so the inviter trusts none:

- `Group::may_invite` tells whether this device may let that one in, before a package is spent;
- `Group::check_package` checks the package itself: its signatures, its dates, and the device and key against the directory;
- `Group::invite` checks both again, and stages one change for all the devices given. It answers one welcome for all of them. Post the change before merging it, then sign the welcome, which cites it.

Give `Identity::join` both signed entries and the log position through the change. The caller computes that position from the one that the change cites, entry after entry, and never copies it from the header of the welcome. The core verifies both frames, the recipient, the shared author and the reference. The change fixes the directory floor. The inviter and the incoming device must be active there. Historical policy signatures and existing leaves use the keys enrolled by that point, even when revoked since; this grants no signing rights. `join` refuses an inviter that the directory revoked later too: the members may have shut it out first. Then a member removes the newcomer before inviting it again.

`Group::change_policy` stages a signed replacement. The current policy judges the change, and the replacement also judges any additions. `Group::apply_change` installs it only after the commit merges. A replacement must preserve all other extensions. Handle `Error::Rejected` by its policy reason: pause on `Format` or `Unknown`.

Process channel entries in log order. `Group::settle` takes any of them, checks it and applies it. When it refuses one, drop the state it touched, then follow `Error::verdict`: the entry is worthless for every reader, or it needs more of the directory, or this device must stop. MLS cannot open a note of this very device: call `Group::check_note`, then compare the entry with what the device sent. What follows is what it does for each kind. Pass a signed revocation announcement to `Group::revoke` with the directory history it cites. The first valid announcement sets the cut-off: earlier notes remain eligible, but later notes from that device are rejected even if they cite an older directory. This does not rotate keys. While a revoked device remains in the group, the client blocks outgoing notes. `Group::unannounced` gives the line to announce when the directory revokes a member and the log does not say so: `Group::write` already refuses.

Use `Group::remove` to stage the removal, then sign and post the change. Every member, including the author, calls `Group::apply_change` on the logged entry. The author's pending change must match the logged bytes and directory point. `Group::prepared` tells whether an entry carries it. `Group::drop_change` lets go of it when the log showed that it counts for nothing, or can no longer take it. Applying the removal advances the MLS epoch; the removed device becomes inactive. Preserve the cut-offs alongside group state across restarts.

The sender binds the note to its envelope using authenticated data. The reader checks the message, the binding, the directory point, the sender's leaf and the writing policy before returning bytes. Use transactional storage: processing a message can advance MLS state before application checks finish. The caller must roll back and reload on failure. The in-memory exchange does not implement a durable outbox, concurrent changes, recovery, or synchronisation with a live server.

## What the tests cover

`devbox run -- task test` exercises the provider and the core with fresh keys and an in-memory reference relay. The frame fixtures test framing separately. The group tests cover two-way exchange, policy changes, revocation and a third device joining after a directory revocation. `task cross` checks the contract and provider-independent core for Android ARM64 and iPhone. On Linux x86-64, set `NDK_HOME` to the root of Android NDK r29 (29.0.14206865) and run `devbox run -- task android`. CI runs this after `task check`. It builds the core and the native provider for Android API 24 and checks the architecture of both Rust archives. It does not link or run a mobile app, or build the native provider for iPhone.
