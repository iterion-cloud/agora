# The client of a shared channel

`agora-federation` implements the client side of the
[experimental two-operator profile](federation-host.md) on Unix. Use synthetic data
only. A new restricted channel has one host device and at most one guest device.
Each device owns its admission history, signing key and OpenMLS state. The relay
orders the opaque notes. There is no import of a v0 log, home, credential or
directory, and no new v0 field.

## What to configure

* Confirm the two distinct origin IDs, log, pairing expiry and dedicated
  ML-DSA-87 public keys independently. Use a private local directory and a fresh
  store key for each profile and device. Keep device seeds and store keys in the
  local vault. Keep operator signing keys separate from devices.
* Select an authenticated endpoint out of band. An origin is an opaque name.
  Never derive a destination from it, follow a redirect or forward a home token.
  A root change requires a new pairing and a new log.
* A trusted local controller must check owner consent, local stops, the current
  device and membership at each origin, and the complete proposed audience.
  The operator can observe device identifiers, timing, sizes and membership
  changes. Guest contributions are informational. No agent launch, paid wake,
  remote action or widened local authority follows from an admission.

## Verify the same history

Create a `Peer` in an empty store. Use `Peer::open` on restart. The authenticated
store binding covers the profile, both names, log, key fingerprints and expiry.
Opening verifies the signatures and the transitions again. The local filesystem
and clock must be trustworthy. A complete copy of an earlier encrypted file
can still authenticate. Compare the prefix with both live authorities and never
restore an older ratchet from backup.

1. Check an unsigned proposal with `Peer::propose` before signing. Supply
   trusted local Unix seconds to `propose`, `ready` and `verify_ready`.
   A proposed timestamp cannot set the local clock or retire the group. An invitation
   needs the host owner's approval. Acceptance needs the invited owner's
   approval and the peer operator's countersignature on the exact tuple, rights,
   log, incarnation, allocated local ID and predecessor. Both origins must be
   current. Signing a proposal leaves the history unchanged.
2. Feed committed `SignedEvent` records to `Peer::observe`. It verifies each role
   against its preconfigured key. A repeat of the same event is harmless.
   A future position suspends the channel until the missing prefix arrives.
   Two signed versions of one position or a signed illegal transition retain
   the conflict and block the channel across restarts. Re-pair on a fresh log.
   `SignedEvent::verify` checks signatures and scope. `Peer::validate` additionally
   checks inclusion in the local prefix. Neither grants application access.
3. `cancel` retires a pending invitation without advancing the epoch. An active
   withdrawal records the application cutoff and freezes the channel. The
   withdrawal transaction discards the old group, pending handshake and both
   queues. Call `check_time` with trusted Unix seconds on resume and expiry.
   Once observed, expiry survives a clock rollback. Expiry never extends a grant.
4. Only the remaining device in the retired group can produce `Peer::ready`
   for the exact proposed resumption. `verify_ready` checks the device key
   attested in the previous group, the withdrawal and its cutoff, the next epoch
   and the proposed time. The host checks both live origins separately.
   Resumption at or beyond 900 seconds of freeze is rejected. Once observed,
   the deadline closes the channel even if the clock moves back. Resumption only
   permits a fresh invitation. The two-device profile retires the entire group,
   so the next acceptance requires a new group and fresh secrets. Recipients
   retain anything they already learned.

## Establish the group

Use `Endpoint::new` with a dedicated device pair. The local operator attests the
exact role, admission and device key after checking device ownership. Hand out
packages and welcomes through an authenticated, consented exchange under the
same current admission. The controller must revalidate both origins before
each handout. This library supplies the bytes and storage. It starts no package
service. `Channel::open` answers `Denied` while the admission built no group for
this device yet, and `Group` when a recorded one cannot be loaded. A stop
between an acceptance and its group is a normal state, and reopening keeps the
evidence readable.

| Boundary | Durable result and recovery |
|---|---|
| B calls `package` | Persist the single-use OpenMLS package and its private state before releasing the public bytes. `Endpoint::resume` with B's device key recovers the original package. |
| A calls `invite` | Validate the package and credential. Commit the group and the Welcome together. `Channel::recover_welcome` requires the original package and a fresh live check. |
| B calls `join` | Check the sender, both credentials, exactly two members, suite, group ID and MLS epoch. Atomically replace the pending package with the joined group. |
| A learns of B's durable join | Authenticate that acknowledgement, then call `acknowledge_welcome`. A lost acknowledgement permits retransmission of the same Welcome. B can reopen its group without joining a second time. |

There is one group per acceptance. An irrecoverable package or device loss
requires withdrawal. If the remaining device cannot establish readiness,
leave the channel frozen and close it. Do not repair it by installing a second
group under the same grant.

## Send, receive and recover

Keep the original `Scope` and `Envelope` (request ID and cited position) on queued work. `authorize`
compares the scope with the active admission, checks the guest's right and
requests both operator signatures for a fresh challenge. Operators must compare
the proposed head against their own latest evidence and check current status.
An operator answering a challenge refuses an incomplete or contested history
and has the device confirm its handle with `Channel::check`. Only then does
the operator sign with its own key, so a handle left from a retired group never
signs.
The callback must bound its own I/O. A missing, late, replayed or mismatched
proof suspends the operation. Responses taking two seconds or more, or reaching
the remaining grant lifetime, are rejected. There is no reusable permit.

* `Channel::encrypt` commits the sender ratchet and exact ciphertext before
  returning. Construct a `request::Operation` with the server challenge and
  authenticated local identity. `encode` checks live status and signs the
  canonical operation. On a lost response use the same request and ciphertext
  with a fresh server challenge. Never encrypt a second time for that retry.
* `Channel::decrypt` accepts a private application message from the other member
  for the expected request, cited number and digest, group and epoch. Check the log position, admission
  cutoff and local author mapping before handing over the entry. The receiver
  ratchet and pending plaintext commit together. A replay fails after reopening.
* `pending` lists outstanding envelopes. `recover` returns the original ciphertext
  for `Append` or the committed plaintext for `Read` under fresh authorisation.
  Call `acknowledge` after the durable append or idempotent inbox transfer.
  Deduplicate the transfer by admission, sender and request. A crash between
  handoff and acknowledgement can repeat this transfer. Each direction holds
  at most 64 items and 8 MiB per device. A full queue rejects new work.
* The encrypted store is a single-writer snapshot. Reopen after any uncertain
  commit. Each operation restores the committed ratchet, including when a
  previous handle survives a reopen. No queue migrates to another admission.
  This small-channel implementation rewrites the snapshot on commit and
  rechecks the full evidence chain at startup.

## Inputs bound by the client

Use the [host Fields encoding](federation-host.md). In this table, each label
expands to `agora.federation/<label>/1-experimental` and is the first field.
Digests and fingerprints here are raw SHA-384 bytes. IDs and roles are ASCII.
The admission event itself uses the host's specified hexadecimal predecessor.

| Label | Remaining fields, in order |
|---|---|
| `store` | profile, host, peer, log, host fingerprint, peer fingerprint, pairing expiry |
| `group` | complete store binding, accepted event digest |
| `device` | group ID, device role, raw device verification key |
| `status` | signing role, accepted event digest, calling role, read or append, request ID, time, fresh nonce |
| `note` | group ID, sender role, request ID, cited number, cited digest |
| `retired` | complete store binding, retired acceptance digest, host device fingerprint, proposed resume digest |

The group ID is the digest of the group input. The device input's operator
signature is the MLS BasicCredential. The note input is authenticated data.
The endpoints use Agora's OpenMLS suite
`MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87`. MLS epoch 1 is the joined
two-member group. The independently increasing admission epoch is bound by the
accepted event digest. There is no algorithm negotiation or downgrade.

## Reproduce the checks

From the repository root run

```sh
devbox run -- cargo test --locked --offline -p agora-federation --all-targets
devbox run -- cargo build --locked --offline -p agora-federation --example federation-witness
```

The [shared cases](../federation/vectors/admission.json) reopen the encrypted
store after each step. The [encoding vector](../federation/vectors/event.json)
covers both signing roles. Further tests use independent stores, interrupted
handshakes, forged or stale proofs, clock changes, collisions and readmission.
A subprocess test kills a synthetic client after sending, a failed receiver
commit, a successful receiver commit and withdrawal.

The `federation-witness` example is a local test fixture for
[Go interoperability](../relay/sharedhttp/interop_test.go). The driver starts two
processes with separate temporary directories. Each process holds its own
operator and device keys. The driver relays the public package and Welcome
between them and forwards each status challenge to the opposite process.
Its test controls set consent, time and availability.
Its own tests check that a status reply waits for missing evidence and stays
suspended after a signed disagreement, before and after a reopen, that a refused
proof keeps a usable group, and that a reopen between an acceptance and its
group keeps the fixture usable.
Only synthetic ciphertext, public evidence and test controls cross that pipe.
`reopen` drops the store and device handles before reading from disk. Exiting
the example discards its temporary identities. Never expose the fixture as an
operator service or supply it with real credentials.
