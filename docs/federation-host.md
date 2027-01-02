# A channel with two operators

**Experimental admission profile `agora.federation/1-experimental`**. For synthetic trials only.
The optional Go package `relay/federation` owns one private file and one new members-only
application log per channel. A host device and at most one guest device participate. The
existing v0 listener has no access to this store. The package starts no listener, discovers
no peers and receives no home token. Changing operator, trust root or hosting log requires
a new channel. Existing channels cannot be imported.

## Pairing and evidence

Both operators must configure the same profile, distinct origin identifiers, hosting log and
independently confirmed, dedicated ML-DSA-87 verification keys out of band. An origin is an
opaque identifier. It is never a network destination. The host chooses a named local owner
and a private path on a trusted local filesystem. Persist both distinct fingerprints
(lowercase hex SHA-384 of each raw verification key) and the pairing expiry. An invitation
expires at or before that limit. Only withdrawal remains possible after pairing expiry.
Changing any pin, expiry or owner binding on an existing journal fails.
The origin, principal, device, membership
incarnation and invitation identifiers each match `[A-Za-z0-9._-]{1,128}`. Device names at the
source can coincide between operators. The hosting log, the owner's local device and each
guest's allocated local device are 32 lowercase hexadecimal characters. The host allocates a
fresh local identifier from the operating system before preparing the invitation. It never
reassigns one, even to the same person. All transmitted integers are in 0 through
9,007,199,254,740,991 inclusive. Times are Unix seconds.

An event is a closed JSON object. Its ordered fields for signing are
`profile, host, peer, log, seq, previous, op, invite, principal, device, membership,
expires, right, epoch, local, cutoff, time`. All are strings except the unsigned integers
`seq, expires, epoch, cutoff, time`. `previous` starts with 96 ASCII zeroes, then the
lowercase hex SHA-384 digest of the preceding encoded event. `seq` starts at 1 and
increments by 1. `cutoff` is the latest committed position of the application log. It
starts at zero and can advance only on withdrawal.

Use Agora Fields encoding. Each field is prefixed by its byte count as an unsigned
eight-byte big-endian integer. Encode a number as eight big-endian bytes with the same
length prefix. Encode strings as UTF-8. Encode an event by prepending the field
`agora.federation/event/1-experimental` and encoding the remaining fields in the order
above. The signature input is three fields, `agora.federation/signature/1-experimental`,
the role `host` or `peer`, and the entire encoded event as one byte string.
The signed object has exactly `event`, `host_signature` and `peer_signature`.
A signs every event. B also signs each acceptance. Signatures use standard padded
base64, 4,627 bytes after decoding. The peer signature is an empty string on all
other events. This profile fixes the algorithms and has no fallback.

## Ordered admission

1. **Invite.** A's named owner approves a new invitation, exact guest tuple
   `(peer, principal, device, membership)`, right `read` or `write`, and expiry
   strictly after the event. The epoch starts at zero. No invitation may be issued
   while another is pending, active or frozen. An expired pending invitation can be
   replaced. All invitation IDs remain spent forever. Withdrawing a pending
   invitation records a protective `cancel` event signed by A. This also happens
   on confirmed withdrawal during redemption. Persist the intent before signing,
   including across outages. Do not advance the epoch or cutoff. The abandoned
   invitation can never be accepted. A fresh invitation needs no group removal
   because the previous one never admitted anyone. Once the host observes expiry,
   it persists that fact before allowing another admission. A wall clock adjustment
   cannot revive an invitation observed expired.
2. **Accept.** B and its named owner explicitly approve the exact invitation and
   the local identifier. A confirms both operators' status. The signed acceptance
   advances the epoch by one and admits the guest. Identical confirmed redemption
   returns the same event while valid. A different tuple, wrong issuer, missing
   consent or expiry denies access. All transitions preserve every invitation field.
3. **Use.** Both sides may read and wait only within this admission, with its exact
   invitation and epoch. Only the host and a guest with `write` may append. Each
   operation requires a fresh proof and current status. The host checks both,
   including for retries, before passing an opaque note to the relay. The scoped
   local identifier is known to the author before constructing the frame. The
   host never rewrites an existing frame. A new admission cannot read the preceding
   epoch's application entries. There is no package endpoint on this profile.
4. **Withdraw.** The host may exclude, and the admitted origin may withdraw its own
   device. Expiry of an active admission triggers the same host-only transition.
   Freeze and application writes are serialized. Record the last committed position
   before another operation can enter. No live peer is needed. Stop pending waits
   and refuse shared use. Repeating withdrawal for the currently frozen grant returns
   its recorded event. Another invite or a second withdrawal after resumption fails.
5. **Resume.** Only the host may present current readiness evidence from the remaining
   member device. The client must have verified the exclusion, the new group epoch
   and its binding to this exact prefix. Both origins must again be reachable.
   Advance exactly one epoch. Nobody may use the shared log until a fresh invitation
   is accepted. Even if the source tuple is unchanged, old invitations, local IDs and
   epochs stay unusable. The signed resumption time must be strictly less than the
   withdrawal time plus 900 seconds.

A failed live check suspends work. An earlier time than the last signed event also
suspends work, except that a protective withdrawal can use the last signed time.
An unavailable signer or uncertain durable write stops the channel. The management
path has no automatic path from a timeout to renewed permission. Private work on
unrelated local channels remains independent.

## Host integration and recovery

`federation.Open(path, cfg)` has one writer. Preconfigure the host, peer, pins,
pairing expiry, owner and log. It requires four trusted adapters, even when
reopening a file. Each call receives a context limited to two seconds. Adapters
must honour cancellation, avoid re-entry into the channel, and never cache a
permission for later use.

| Adapter | Required action |
|---|---|
| `Verify` | Authenticate the exact caller incarnation and consent to the requested action, including the admission, note or cursor. On withdrawal verify either local authority or B's evidence. On resumption verify the remaining device's group exclusion evidence. |
| `Live` | Confirm current status at both pinned origins for this decision. An authenticated loss of active membership returns `ErrWithdrawn` and freezes the log. Unreachable or uncertain status suspends work. |
| `Seal` | Prepare the signatures on the proposed event. A protective withdrawal requires only A. Keep all tentative events private until committed. |
| `Validate` | Check the exact signatures against the two pinned keys and role-specific signing inputs, both before committing and on every replay. |

Only the optional clock has a default. The Go package checks scope and evidence
shape. The adapters supply identity, consent, signature verification, group
readiness and current status. The host holds no group keys. Keep operation proofs
out of logs and storage. The private control stream contains the binding, expiry
markers, freeze intents and public signed events. Access to this metadata needs
its own local policy. Use `History(after)` only for authorised management transfer
after a successful commit. A historical signature alone grants no current access.

The private control stream and the application log share the file's exclusive
lock. One channel mutex orders final authorisation, relay commits, cutoff
selection and freezes. A withdrawal first commits the cutoff and local freeze
intent. An interruption before signing leaves the channel unusable until that
same withdrawal can be completed. Before admitting work on restart, replay the
ordered history, verify the signatures, check the application head and rebuild
the relay's local member list from the latest decision. A storage error with an
uncertain outcome suspends access until reopening. Retry a lost receipt with
the original request ID and identical opaque bytes under a fresh proof.

A recovered pending freeze remains observable during a signer outage.
Poll `FreezeStatus()` locally. Its escalation signal becomes true after 60 seconds
without a resolution. The host durably ends admissions and shared work after
900 seconds, checked on polling, restart and before resumption even without a
supervisor. It retains the withdrawal and history. No network alert is sent.
`Close()` only releases the file handle. Restore and any observations of expiry
assume a trusted filesystem and clock. Substitution of an older complete file
requires an independent continuity check at the operators.

The trial applies a 1 GiB relay organisation limit to application entries.
`Wait` allows one outstanding call per local device and sleeps outside the mutex
for at most 30 seconds. A change wakes it immediately. On quiet channels it
checks authorisation again every second subject to gate and adapter latency.
Readers start at the greater of their cursor and the withdrawal cutoff. Authors
must check cited digests and group context independently. The server sees
opaque notes, local device IDs and positions. There is no automatic forwarding,
re-encryption, package distribution, external action or credential exchange.

## Cross-language admission cases

The [admission traces](../federation/vectors/admission.json) have top-level
`profile, host, peer, log, cases`. Each case starts on a fresh log with a name
and a sequence of steps. Every step has `op, now, expect`. Additional fields
depend on the operation. These traces inject the results of proof verification,
not credentials. All other fields are rejected.

| Operation | Additional fields | Success |
|---|---|---|
| invite | invite, principal, device, membership, expires, right | invited |
| accept | invite, principal, device, membership, live, consent | admitted |
| read or append | invite, live, epoch | allowed |
| withdraw | invite | cancelled before acceptance, frozen after acceptance |
| resume | epoch, live | resumed |

`live` and `consent` are booleans. Read and append steps act for the guest.
A refusal is `denied`. An otherwise valid action with no live status is
`suspended`. The [encoding vector](../federation/vectors/event.json) independently
checks the event digest and the two role-specific signature inputs.

## Status latency experiment

From `relay/` on Linux amd64 with Go 1.26 and an Intel Core i9-14900HX, run

```sh
GOWORK=off go test -p 2 ./federation -run '^$' -bench '^BenchmarkStatusLatency$' -benchtime=100x -count=1 -timeout=3m
```

Each profile uses four independent file-backed channels. Each worker reads
one preloaded opaque entry 25 times in sequence. The measurements include
the gate, caller check, live check and relay read. Initialisation, admission,
the original durable append and cleanup are outside the timed interval. The
test injects the indicated delay into one combined live-check callback for
both origins. The caller proof check is local and synthetic. No network,
TLS, post-quantum signing or origin service is measured here. Percentiles
use the nearest rank among 100 individual wall-clock observations. The p99
increase is relative to the zero-delay control.

| Injected delay | p50 read | p99 read | Added p99 | Caller checks / read | Live checks / read | Suspended |
|---|---:|---:|---:|---:|---:|---:|
| 0 ms | 0.006 ms | 0.162 ms | — | 1 | 1 | 0/100 |
| 20 ms | 20.22 ms | 20.42 ms | 20.26 ms | 1 | 1 | 0/100 |
| 100 ms | 100.4 ms | 100.5 ms | 100.3 ms | 1 | 1 | 0/100 |
| 300 ms | 300.5 ms | 300.9 ms | 300.7 ms | 1 | 1 | 0/100 |
| 2,100 ms | 2,001 ms | 2,001 ms | about 2,001 ms | 1 | 1 | 100/100 |

With one request in flight per channel, the remote status delay dominates.
Every timed-out read returned an empty result. This narrow experiment leaves
queueing behind the gate on a busy shared channel unmeasured.
