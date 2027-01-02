# A private channel between two Agora operators

**Experimental, synthetic data only.** This is an opt-in implementation of the
[first native trial](proposals/citadel-federation.md#4-federation-by-invitation).
Use `agora.federation/1-experimental` for one new channel, one hosting member
device at A and one invited member device at B. A sequences the entries. B
keeps control of its identities. No new route or admission type is added to
`agora.relay/0`. Starting an ordinary v0 relay enables no peers.

## Run the trial

On Unix with the project's Rust toolchain, Go 1.26 and the prerequisites for
the Go race detector, run this from the repository root.

```sh
devbox run -- task test:federation
```

The [integration test](../relay/sharedhttp/interop_test.go) uses a disposable
journal and two independent Rust processes. Each process owns one synthetic
operator, one device and a separate encrypted store.
An ephemeral HTTPS server binds only to loopback. The Rust client obtains a
challenge, submits a signed OpenMLS note and reads it back through the Go
handler. The test deliberately reuses a source device ID and request ID on
both sides. It checks ordered delivery in both directions, a changed payload,
lost acknowledgment, single-use challenges, reopening before and after
decryption, status failure, host exclusion during a partition, denial after
restart and a fresh admission with no access to the first two entries.

Four client operations cross HTTPS. A appends and B reads. After removal and
readmission, B appends and A reads. The other requests exercise the handler
directly. The test coordinator relays public setup data, signed approvals,
the package and Welcome, and per-operation status challenges over local pipes.
Each side checks the history it committed to disk. During the partition A
records a withdrawal while B retains its earlier state. Both reopen. When
connectivity returns, A refuses B's live check before B has seen the missing
evidence. B then catches up and both verify the same cutoff before resumption.

Each process generates its own keys and retains its own plaintext. The Go
driver controls the synthetic clock, owner approvals, relay availability
checks and delivery. Never register the test pipes as network services.
The trial runs on one machine with no public listener, discovery service or
background agent launch. A real deployment needs independent operators and
an authenticated management path.

## Components and responsibilities

| Component | Responsibility |
|---|---|
| [Host](federation-host.md) | Store operator pins, order invitation, acceptance and withdrawal, order notes, preserve the cutoff and recover on reopening |
| [Device](federation-peer.md) | Verify the signed history, persist group state, check both authorities, encrypt and decrypt |
| [Shared HTTPS](transport.md#private-shared-channel) | Reach only the preconfigured destination under one private root, with no home token |
| [Local scheduler](daemon.md) | Keep control traffic first, persist inbox and claim outcomes, enforce local wake and effect policies |
| [Organisation placement](../relay/relayhttp/README.md#static-placement-by-organisation) | Keep independent v0 tenants on assigned stores, with no route to this channel |

A shared identity is the tuple of issuer, principal, device and membership
incarnation, within one invitation, log and epoch. Never infer it from a
display name or transfer home credentials. A supplies a fresh device projection
for each accepted guest. History is resolved from the signed prefix at that
position. Both owners must understand that the operators can observe identifiers,
access decisions, sizes and timing. Previous recipients may retain their copies.
A channel conveys no access to another service or durable knowledge space.

## Host wiring

1. Confirm the origin IDs, independent operator verification keys, expiry,
   log ID, TLS root and network destination out of band. Pin the destination
   in local policy. Use a private path and a dedicated store for this channel.
   Keep the management path separate. Do not mount it under the v0 multiplexer.
2. Open `sharedhttp.Open(path, cfg, verifyDevice)`. Keep the channel handle
   private. The host supplies all [authority callbacks](federation-host.md).
   `Verify` enforces local consent and policy, including readiness at resume.
   `VerifyDevice` verifies the exact device and request under the current grant.
   `Live` requires both origins to confirm status, including on retries and
   wait rechecks. Reserve `ErrWithdrawn` for an authenticated withdrawal.
   Unavailability suspends a request. Apply a two-second deadline to each
   authority check. The callbacks must respect cancellation.
3. On the management path call `Invite` and `Accept` with verified approvals.
   `Seal` only proposes signed evidence. Export with `History` after the durable
   commit. Replay any missing evidence in order. Never give an uncommitted
   proposal to `Peer::observe`. Pause if evidence conflicts. Deliver the single-use
   device package and Welcome through authenticated, authorised channels.
4. Use a dedicated TLS 1.3 server, P-384 + ML-KEM-1024 and AES-256-GCM.
   Configure bounded connections, per-origin request quotas, header and body
   deadlines, and a response deadline long enough for a 30 s wait and final
   checks. The handler also limits outstanding nonces and concurrent uploads.
   Reject plaintext, redirects, cookies and home credentials. Never log request
   or response bodies. Trust an independent root at each service boundary.
5. On withdrawal, immediately stop shared work. Poll `FreezeStatus` for
   escalation and terminal closure. Observe the durable cutoff, discard the
   old group, and require the remaining device's readiness for this exact
   transition. A successful resume permits a new invitation. It never revives
   an old one. If readiness cannot be proved, keep the channel frozen. Local
   work without unresolved shared dependencies can continue.

## Application requests

Only two paths exist. Both require POST, with no query or alternate path spelling.

- `/challenge` takes an empty body and returns `{"challenge":"…"}` with 32
  random bytes in standard padded base64. It is local to one handler, single-use
  and expires in 10 seconds. There are at most 128 outstanding challenges.
  Request another one after any ambiguous result.
- `/operate` takes `application/json`. The top-level keys, in order, are
  `operation` and `signature`. The operation has exactly `profile, log, head,
  action, caller, invite, epoch, after, note, challenge` in that order. The
  caller has `origin, principal, device, membership`. The head is the digest
  of the signed acceptance. Identifiers use the host profile's ASCII alphabet.
  The device signs the ASCII domain `agora.federation/request/1-experimental`,
  one zero byte, then the compact UTF-8 JSON operation. The signature is
  ML-DSA-87 in standard padded base64. No whitespace, duplicate fields,
  unknown fields or alternate encodings are accepted. Use the
  [Rust encoder](../crates/agora-federation/src/request.rs) or
  [Go types](../relay/sharedhttp/handler.go).

`append` has `after=0` and a note with `request, kind, cites, payload` in
that order. Only `kind="note"` is accepted. The citation has `number, digest`.
The payload is the opaque encrypted note. A success returns a v0-shaped
`Appended`. Both `read` and `wait` send `note=null` and the last known
position. Read returns a v0-shaped page bounded by the current admission.
Wait returns a single `last` position. A response is a hint until the
corresponding page, membership and application content are verified.

Use `SharedHttps::challenge`, `Operation::prepare`, `Operation::encode` and
`SharedHttps::operate` in order. Refusals have no body. A malformed request
can return 400, an invalid grant or proof 403, a relay conflict 409, and
unavailable authority or capacity 503. On an uncertain append, reconcile the
same request and exact stored ciphertext under the original admission, obtain
fresh status and sign a fresh challenge. Never silently send queued work to a
later admission. A new task or claim must pass the receiving owner's policy.
An external message is informational and its paid wake budget defaults to zero.

## What remains before enabling an operator

The test proves interoperability of the host and peer for this narrow profile.
It does not provision real consent, attest identity, deliver packages between
organisations, run an operator's status service or supervise the daemon.
These are explicit integration points. Run an isolated pilot with consenting
operators before any operational use. Review the complete profile independently,
exercise actual outages and key rotation, and measure live authorisation,
fan-out and recovery on the target machines. Keep synthetic data until the
project's experimental restriction is lifted. The storage load results cover
the Go journal only.

The [roadmap](proposals/citadel-federation.md#6-implementation-order-and-rollback)
makes moving individual logs conditional on a measured tenant storage limit.
Public discovery, transitive forwarding, migration of existing channels and
regional replicas have no activation path here. To stop the trial, block new
admissions and sends, complete withdrawals on the management path, close the
private service and retain evidence under the owners' policies. Leave v0
services running.
