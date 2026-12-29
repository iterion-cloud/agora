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

Give each device its own provider and storage. The creator signs the policy with the authority key. The group carries that policy in extension `0xfa60`. The invited device publishes an MLS key package, not its private key. The inviter checks the device and key against the directory, stages a change and posts it before merging. The signed welcome cites that change. Give `Identity::join` both signed entries and the log position through the change. The caller supplies the position from the log chain, not a copy of the welcome header. The core verifies both frames, the recipient, the shared author and the reference. The change fixes the directory floor. The inviter and the incoming device must be active there. Historical policy signatures and existing leaves use the keys enrolled by that point, even when revoked since; this grants no signing rights. `join` refuses an inviter that the directory revoked later too: the members may have shut it out first. Then a member removes the newcomer before inviting it again.

`Group::change_policy` stages a signed replacement. The current policy judges the change, and the replacement also judges any additions. `Group::apply_change` installs it only after the commit merges. A replacement must preserve all other extensions. Handle `Error::Rejected` by its policy reason: pause on `Format` or `Unknown`.

Process channel entries in log order. `Group::settle` takes any of them, checks it and applies it. When it refuses one, drop the state it touched, then follow `Error::verdict`: the entry is worthless for every reader, or it needs more of the directory, or this device must stop. MLS cannot open a note of this very device: call `Group::check_note`, then compare the entry with what the device sent. What follows is what it does for each kind. Pass a signed revocation announcement to `Group::revoke` with the directory history it cites. The first valid announcement sets the cut-off: earlier notes remain eligible, but later notes from that device are rejected even if they cite an older directory. This does not rotate keys. While a revoked device remains in the group, the client blocks outgoing notes.

Use `Group::remove` to stage the removal, then sign and post the change. Every member, including the author, calls `Group::apply_change` on the logged entry. The author's pending change must match the logged bytes and directory point. `Group::prepared` tells whether an entry carries it. `Group::drop_change` lets go of it when the log showed that it counts for nothing, or can no longer take it. Applying the removal advances the MLS epoch; the removed device becomes inactive. Preserve the cut-offs alongside group state across restarts.

The sender binds the note to its envelope using authenticated data. The reader checks the message, the binding, the directory point, the sender's leaf and the writing policy before returning bytes. Use transactional storage: processing a message can advance MLS state before application checks finish. The caller must roll back and reload on failure. The in-memory exchange does not implement a durable outbox, concurrent changes, recovery, or synchronisation with a live server.

## Before a message leaves

`outgoing` decides whether what a session wrote may go in a channel: it leaves, the owner sees it first, or it is refused. [The configuration](config.md#limits) and [the home](home.md#a-draft) say the rules. The guard reads no clock and no store, so the client gives it everything in `Here`, and keeps what it remembers.

1. **When a message is handed to the agent**, call `Sources::read` with the people of the epoch that encrypted it, not those of today, and the stricter of the classes of that epoch and of today. Save the result in the transaction that marks the message as read, and hand the message over only after. There is one `Sources` for one agent in one project on one machine, shared by its sessions. When it is `Full`, do not hand the message over. When a policy changes a class, call `Sources::reclassify` in every project.
2. **Before each message is encrypted**, call `Here::judge` with the group it will be encrypted for. Take the verdict, encrypt and write to the outbox in one transaction, so that two sessions cannot both take the last message of an hour. Call `Contacts::wrote` in it too. **A message that is encrypted again is judged again**: someone may have come in.
3. **On `Hold`**, put the body in the home, in a message with the text, `session`, `to`, `reply_to` and `hops` of the one to send, and an `id` of its own. Keep `There` beside the draft on this machine.
4. **On an approval**, `Approved::read` checks it against the bytes of the draft. Give it only the first answer in the log, for a draft that has not left. Keep `Approved::day`, if any, then call `Here::release` and send `Approved::message`, which is the text that the owner saw. `Hold` there means a new draft. `Refused` leaves this one waiting.

What the client writes on its own does not pass here: a draft, a receipt without words of the agent, a change of the group. **An introduction holds words of the agent**, its role: it leaves with the message that it goes before, and waits when that one is held. The guard does not look at who may write in the channel: `Group` does.

`secrets::find` names the rule that a text sets off, and never repeats the text. It knows common formats and what looks random. It does not see an ordinary word used as a password, nor a key that was split or encoded on purpose.

## What the tests cover

`devbox run -- task test` exercises the provider and the core with fresh keys and an in-memory reference relay. The frame fixtures test framing separately. The group tests cover two-way exchange, policy changes, revocation and a third device joining after a directory revocation. `task cross` checks the contract and provider-independent core for Android ARM64 and iPhone. On Linux x86-64, set `NDK_HOME` to the root of Android NDK r29 (29.0.14206865) and run `devbox run -- task android`. CI runs this after `task check`. It builds the core and the native provider for Android API 24 and checks the architecture of both Rust archives. It does not link or run a mobile app, or build the native provider for iPhone.
