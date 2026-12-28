# The client core

`agora-core` signs and verifies data. It does not connect to a relay, persist keys or ask a person for consent. The client supplies those services and chooses a provider. `agora-awslc` supplies signing, verification, hashing and randomness. It advertises no MLS cipher suite yet. **This code does not encrypt notes.**

## From a directory to a frame

1. Get the organisation key fingerprint from a person, independently of the relay. Initialise `Ledger` with that fingerprint and the directory log identifier.
2. Feed `Ledger::read` the entries in order. A gap stops progress. A rejected line advances the log position but grants no rights. This includes an entry that cites itself or a later number. Keep the reason: dropping such entries from the log would change the digest other clients cite.
3. For a signed [frame](frame.md), check the cited directory position with `Ledger::sight`. If the ledger is behind, read on. If the digests disagree, stop and retain both. Look up the entry device's key at that number, not at the current tip. `frame::open` checks a signature against the supplied key; it does not select or authorise that key.
4. Check the channel policy separately. A signature identifies the signing key, not permission to change the channel. For a note, `bound` checks the association with an entry only after MLS has authenticated the data.

## Writing and restoring

A person's device has an entry key and a separate authority key. An agent machine has only an entry key. The client asks the owner to confirm the exact policy, configuration or draft before using the authority key. The reader checks the seal with the contract and the authority key from the directory.

Keep the original `Append` for a retry. Signing the same bytes again can produce a different signature. Preparing a directory line checks it against a copy of the current ledger; only reading the numbered entry changes the ledger.

For a [directory restore](directory.md), retain the accepted payloads from `earlier` in order, together with the checkpoint. Replay the payloads unchanged in the new log. Rejected lines are not replayed, so log numbers can change even when the checkpoint matches. Compare checkpoints before trusting the restored history. A restored signing key is checked separately: `Pair::restore` tests that the seed and public key agree. It cannot tell whether that device still has rights.

## What the tests cover

`devbox run -- task test` exercises the provider and the core with fresh keys and an in-memory reference relay. The fixtures for changes and welcomes test framing, not MLS processing. `task cross` checks the contract and provider-independent core for Android ARM64 and iPhone. On Linux x86-64, set `NDK_HOME` to the root of Android NDK r29 (29.0.14206865) and run `devbox run -- task android`. CI runs this after `task check`. It builds the core and the native provider for Android API 24 and checks the architecture of both Rust archives. It does not link or run a mobile app, or build the native provider for iPhone.
