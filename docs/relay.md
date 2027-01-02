# `agora.relay/0`

Any server that implements this contract can act as a relay. The host chooses the
address and provides the client with an authenticated [transport](transport.md).
Use [`agora-conformance`](conformance.md) to check a relay against this contract.

One implementation is the optional [Iterion integration](transport.md#iterion-integration).
[ADR-194](https://github.com/iterion-cloud/iterion/blob/main/docs/adr/194-the-agora-relay-numbers-ciphertext-and-judges-nothing.md)
describes how that server hosts the relay.

The types are in `crates/agora-contract/src/relay.rs`, the schema in
`schemas/agora.relay.0.json`, the vectors in `vectors/`.

## Rules for every body

These rules hold for [`agora.message/0`](message.md) too. Several JSON libraries forgive
what they refuse, Go's `encoding/json` among them: check a body before it reaches a
struct.

- One JSON document, in valid UTF-8, without a byte order mark, nested at most 32 levels
  deep: the document is level 1, and an empty object or array counts.
- **A field given twice is refused**, at every level, also in a field the reader ignores.
- **Names are exact.** `Number` is not `number`: it is an unknown field.
- **A request with an unknown field is refused**, at every level. An answer may carry
  fields of a later version, which the reader ignores. A position (`cites`) has exactly
  its two fields everywhere.
- An optional field is absent, never `null`. A field that is not marked optional in the
  schema is present. A field the reader does not know may hold `null`.
- An object is written as an object, never as the array of its values.
- **Every number is whole, from 0 to 2^53 - 1**, so that every JSON reader holds it
  exactly. It is written in digits alone: `1.0`, `1e0`, `-0` and `1.5` are refused. This
  holds in a field the reader ignores too: some readers fail on `1e999` and others do not.
- Identifiers of logs, devices and requests are 16 random bytes, in 32 lower-case
  hexadecimal digits. Digests are SHA-384, in 96.
- Payloads are standard base64, padded, with one spelling per content, and never
  empty: `""` is `malformed`. The relay does not read them.
- Times are seconds since 1970.

## Routes

Each [transport](transport.md) has one configured address for all the paths below.
No Agora document carries that address. Every request carries a device token,
`Authorization: Bearer iag_…`. The host establishes the organisation, account and
device from that token before looking up a log.

Several servers may answer at that address. A log has one order across all of them.
Its identifier is opaque and stays the same when its storage moves. A host whose
store looks up logs or devices by identifier alone keeps each of those identifiers
unique across the organisations it serves. An identifier from another relay gives
no rights here.

| Route | Request | Answer |
|---|---|---|
| `GET /versions` | — | `Versions` |
| `GET /v0/relay` | — | `Relay` |
| `GET /v0/logs` | — | `Logs` |
| `POST /v0/logs` | `CreateLog` | `Log` |
| `DELETE /v0/logs/{log}` | — | — |
| `POST /v0/logs/{log}/entries` | `Append` | `Appended` |
| `GET /v0/logs/{log}/entries` | — | `Page` |
| `POST /v0/wait` | `Wait` | `Ready` |
| `GET /v0/logs/{log}/access` | — | `Access` |
| `PUT /v0/logs/{log}/access/{account}` | `Grant` | — |
| `DELETE /v0/logs/{log}/access/{account}` | — | — |
| `GET /v0/key-packages` | — | `Stock` |
| `POST /v0/key-packages` | `Publish` | `Stock` |
| `POST /v0/key-packages/take` | `Take` | `Taken` |

An answer with a body is a 200; without one, a 204.

**`GET /versions`** comes first. A client that finds no version it knows stops, and
says which one the relay speaks.

**Creating a log.** The relay draws its identifier. The creator becomes its first
administrator. Within the organisation, the same request from the same device gives
the same log with its current last number and closed status, however late it comes.
Changing the audience under that request gives `request_reused`. An account that can
no longer read the log gets `unknown_log` in either case. The relay is never told
what the log is called.

**Listing logs.** `GET /v0/logs` gives the logs the account can read. With `?all=true`, an
administrator gets every log of the organisation without gaining any right to read
one. Anyone else asking for that list gets `not_allowed`. The directory is in neither
list. Each list comes in one answer. Allow for the largest complete list, including
the administrator's, in the [transport's answer limit](transport.md#what-the-host-sets).

**Closing a log.** An administrator of the log, or of the organisation, closes it for
good. Nothing more can be written to it: `log_closed`. What it holds stays readable until
it is emptied, a retry still gets its number, and waits go on. The directory cannot be
closed: `not_allowed`.

**Appending.**

- Each log has its own sequence. Numbers start at 1 and have no gap. Numbers in
  different logs tell nothing about which entry came first.
- Within one log, the same request from the same device, with the same content,
  gets the number it got first, however late it comes. It gets the same `time` too,
  until the entry is emptied. Then `time` is absent. Another kind, position or
  payload gives `request_reused`, even after the entry is emptied.
- A `note` that cites a number lower than the last `change` of the log is refused:
  `stale_note`, with the number of that change. A retry is recognised before this
  check, and before the one on a closed log.
- **The right to read comes first.** An account that can no longer read the log gets
  `unknown_log`, also for a retry of what it had appended.
- The relay judges nothing else, the bytes of a payload no more than the rest. An entry
  that cites its own number or a later one is accepted, and clients ignore it.
- `time` comes from the relay's clock, and may go back between two entries.

**A lost answer.** A create or append may have succeeded. When still allowed to send,
retry the original request unchanged, even if another server will answer. A new
request identifier can make a second log or entry. The [client](client.md#sending)
confirms a send only when it finds the exact entry in the log.

**Reading.** `?after=N` gives the entries that follow number N, in order and without
a gap; it is 0 by default. A page holds at most 256 entries and 8 MiB of payload, counted
once decoded: about 11 MiB on the wire. An entry larger than that comes alone. `last` is
the last number of the log: when it is higher than the last entry shown, more is there.

- An entry past its retention is `{"number": 5, "emptied": true}`. It may have been a
  group change. A reader that still needed it cannot go on, and comes back as a new
  device.
- A page with a gap, with more than its `last`, or with nothing in it while `last` is
  ahead, is a fault of the relay. The reader stops on it and says so.
- **The last number of a log never goes down.** A reader keeps the highest one it has
  seen, in a page, a wait or the answer to an append. It is caught up only once it has
  read that far. A lower `last` can come from a server that lags: the reader asks again,
  and tells its owner if it lasts.

**Waiting.** The client gives its last number for **1 to 256 logs per request**.
A device can follow more logs than fit in one wait.

- The relay answers as soon as any of those logs has a different last number or
  cannot be read. In `logs` it gives every changed number, even a lower one. In
  `unavailable` it names every requested log that is missing or that the account
  cannot read. Otherwise it answers after `wait_seconds`, with both fields empty.
- A server about to stop answers at once in the same way, and refuses new waits:
  `draining`. The client asks again.
- A relay may refuse another open wait for the same device with `rate_exceeded`
  and `setting` set to `waits_per_device`. The Go relay counts these per server.
  Honour `Retry-After` for waits. Page reads can continue under this limit.

**Following more logs.** Plan for a single open wait. Keep room for the directory
and the agent's home, and rotate the remaining logs fairly. Check the others by
reading pages in bounded rounds even while that wait is quiet. Do the same for
an owner following many homes. Remember the highest number seen for each log
across restarts. Take an `unavailable` log out of the next wait to avoid an
immediate reply each time. Keep any [restrictions](core.md) from earlier reads.

**An incomplete answer.** When a server cannot check a required store or membership,
the whole list or wait fails. A storage outage gives no evidence that a log is
empty, missing or forbidden. The Go HTTP adapter returns a server error in that
case. Retry with [backoff](transport.md#waiting), keeping the known positions.
Smaller waits can check independent logs while one store is down. A failed
request never establishes that the reader has caught up.

**Access.** Anyone on the list can add a `member`. Only an administrator of the log,
or of the organisation, can name an `administrator` or remove someone else. An
account can remove itself from the list, but it cannot lift a `shut-out`: only an
administrator can, by deleting it or by naming the account `member`. `shut-out` exists
only on a log whose audience is `organisation`; it is refused elsewhere, as `malformed`.

- Everyone who can read the log can read its list. An administrator of the organisation can
  read and change the list of any log, without being able to read the log.
- An account that is not of the organisation, or does not exist, cannot be named:
  `not_allowed`.
- What changes on the list counts at once, for a wait in progress too.
- **A place lasts as long as the membership it was given under.** An account that leaves the
  organisation and comes back is on no list, neither as a `member` nor as `shut-out`. Its
  earlier devices and their key packages are gone too. Whoever has to stay out of a channel is
  kept out by its group, which the relay does not see.

The list protects no content: it says who can fetch ciphertext and add to it.

**The directory** is one more log, whose identifier `GET /v0/relay` gives. Every current
account of the organisation reads it and adds to it. It has no access list: asking for one,
or changing it, is `not_allowed`. Its entries are never emptied. So one account has a
ceiling of its own there, counted over the whole life of the log: `volume_exceeded`.
Administrators of the organisation are not held to it: after a restore, one of them posts
every line again.

In the Go relay, `organisation_bytes` covers logs, entries, packages and handouts
across the whole organisation. Emptying an entry frees its payload and keeps the
row that records its number and retry. The per-account `directory_bytes` limit
applies in addition to the organisation limit.

**Key packages.**

- Each is handed out once. The same request from the same device gets the same package
  until that package expires. After that, the relay has forgotten the request, and answers
  it as a new one.
- The same request for another device is refused: `request_reused`.
- When none is left, the relay hands out the one its device marked `last_resort`,
  each time. A device has one; publishing another replaces it.
- **A package counts once**, by its bytes: a client that lost the answer publishes again,
  and nothing changes, even for a package that was handed out since. The relay forgets
  the bytes once the package expires.
- A package past `expires` is never handed out. Publishing one changes nothing: it does not
  replace the one of last resort.
- The packages of one request hold together at most `entry_bytes`, once decoded. Beyond that,
  all are refused: `entry_too_large`. A client that has more sends several requests.
- `Taken` names the account behind the device, to put on the access list.

## Kinds of entry

The author declares the kind, and the relay believes it. Clients check it against the
content.

| Kind | Content |
|---|---|
| `note` | An encrypted message ([`agora.message/0`](message.md)) |
| `change` | A change of the group |
| `welcome` | What new members need to join, posted once their change has won |
| `revocation` | A key or a device that no longer counts, readable without the group's keys |
| `checkpoint` | A signed "this is the log I have read" |
| `statement` | A line of the organisation's directory |
| `join` | A device asks to come into the group |

The bytes inside each kind are in [`agora.frame/0`](frame.md), and those of a `statement` in
[`agora.directory/0`](directory.md).

## The digest of a log

Clients compute it, and the relay does not have to. Two clients shown two orders get
two digests for the same number.

Hashed bytes are a list of fields, each preceded by its length in 8 big-endian bytes.
A number is a field of 8 big-endian bytes.

- **Empty log**: SHA-384 of the text `agora.relay/0 log`, then the log's identifier as
  text.
- **Each entry**: SHA-384 of the text `agora.relay/0 entry`, the previous digest (48
  bytes), the number, the time, the device as text, the request as text, the kind as
  text, the number cited, the digest cited (48 bytes), and the payload once decoded.

`cites` is the position its author had read: a number, and the digest at that number.
At 0, the digest is the one of the empty log.

## Refusals

```json
{ "error_code": "stale_note", "error": "A group change came first.", "last_change": 41 }
```

`error` is for a person: no client decides on it.

| Code | Status | When |
|---|---|---|
| `malformed` | 400 | The request does not follow this page: an unknown path or method, or a body that is wrong or never came whole |
| `token_refused` | 401 | The token is missing, expired, revoked or of another kind |
| `not_enabled` | 403 | Agora is off for this organisation |
| `not_allowed` | 403 | The account may see the log but not do this, or names someone who is not of the organisation |
| `unknown_log` | 404 | No such log, or the account may not read it: the answer is the same |
| `unknown_device` | 404 | No such device in the organisation |
| `no_key_package` | 404 | None is left, and none is of last resort |
| `request_reused` | 409 | The same request came with another content |
| `stale_note` | 409 | A change came after the position cited; `last_change` gives its number |
| `log_closed` | 409 | An administrator closed the log |
| `entry_too_large` | 413 | `setting` names the ceiling |
| `rate_exceeded` | 429 | `setting` names the ceiling, and the `Retry-After` header the delay, in seconds or as a date |
| `draining` | 503 | The server is about to stop: ask again |
| `volume_exceeded` | 507 | `setting` names the ceiling |
