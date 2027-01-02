# `agora.directory/0`

The directory of an organisation says **which key speaks for whom**. It is one log of the
relay, whose entries are all of kind `statement`. The types and the rules are in
`crates/agora-contract/src/directory.rs`, the schema in `schemas/agora.directory.0.json`, the
vectors in `vectors/directory.json` and `vectors/directory-lines.json`.

```
organisation key ──signs──► person ──signs──► their devices
                                   └─signs──► their agents
```

Any account of the organisation can post a line, and the relay judges none. **A line counts
by its signatures and by the lines before it**, so two clients that read the same log know the
same people.

The directory holds identifiers drawn at random and keys, never a name. Names travel
encrypted, between members: erasing an account stays possible.

## The payload of a line

A list of fields, each preceded by its length in 8 big-endian bytes, with nothing after the
last:

| Field | |
|---|---|
| Format | The text `agora.directory/0` |
| Line | A JSON document, see below |
| Attached keys | The ML-DSA-87 public keys that the line names, 2592 bytes each, in the order of the table of kinds |
| Signatures | One per name in `by`, in the same order: ML-DSA-87 (FIPS 204), with an empty context, 4627 bytes |

- **A key is named by its fingerprint**: the SHA-384 of its bytes, in 96 hexadecimal digits.
  The line holds the fingerprints, and the keys travel beside it.
- **Every signer signs the same list**: the text `agora.directory/0 line`, the fingerprint of
  the organisation's key (48 bytes), the line byte for byte.
- The signature does not cover the log, the number or the account that posts. The same lines
  can thus be posted again after the relay was restored.

## Kinds of line

| `kind` | Fields | Attached keys | Signed by |
|---|---|---|---|
| `organisation` | `key`, `log`, `restorers` | `key` | The organisation |
| `person` | `person`, `device`, `level`, `key`, `authority`, `recovery` | `key`, `authority` | The organisation |
| `device` | `person`, `device`, `level`, `key`, `authority`, `recovery` | `key`, `authority` | One of: a `separate` device of that person; two devices of two other people, both in the directory before them; the recovery code |
| `agent` | `agent`, `person`, `device`, `key` | `key` | A device of that person |
| `revocation` | One of `person`, `agent`, `device` | — | The organisation; or, for an agent or a device, any device of the person it belongs to |
| `checkpoint` | `log`, `lines`, `digest` | — | The organisation |

Every line also has `kind` and `by`: the list of its signers, each `organisation`, `recovery`
or the identifier of a device. An agent's device signs no line. When `recovery` is in `by`,
whatever the kind, the key of the code comes after the other attached keys: nobody has seen it
before.

- **A person's device has two keys.** `key` signs its frames and stands in the groups, all
  day, without asking. `authority` signs lines, and only what its owner has just confirmed.
- **`level`** is `shared` when an agent runs under the same account of the same machine, and
  `separate` otherwise. It is fixed here, by those who let the device in. No device declares
  its own level elsewhere.
- **`recovery`** names the key of a code that the person wrote down. It serves once: the line
  that it signs names the next one. So does a line signed by two other people. A separate
  device may replace the code, or leave it.
- **The organisation's key alone never gives a known person a new device.** Whoever steals it
  can invent a person, and everybody sees the line. They cannot become one who is there: two
  people they invent came after everyone else, and vouch only for those who come later still.
  The first two people have nobody before them, so only their code brings them back.
- An agent belongs to one person for good, and may run on several machines: one line each.

## The first line

`organisation` is the first line that counts. Its key is the one whose fingerprint the client
got **from a person**, with the invitation, never from the relay. Its `log` is the log it is
in: the first line of an earlier directory does not open this one. `restorers` is there
only [after a restore](#after-a-restore).

**Two keys can have directories in the same log.** Even identical log positions
and digests need the [profile's verified fingerprint](setup.md#local-profiles)
to say which directory counts. A device, person or agent identifier has meaning
under that authority. A matching name or identifier issued elsewhere grants
no rights here. Only a device recognised by this host can use the relay.

## When the organisation's key is lost or stolen

No line replaces it: whoever stole it could sign that line too. Another key makes another
directory. Its holder signs a `person` line for each person, who may keep their identifier and
their keys, and each person signs again for their own devices and agents. **A client follows
the new directory only once its owner has compared the new fingerprint with a person**, as for
the first one.

Give that key a new [profile](setup.md#local-profiles). Keep the old binding and
its pending requests separate. Neither a directory checkpoint nor a change of
relay address rebinds a group to a different fingerprint.

Until then the old one goes on without new people. But after a restore of the relay, nobody
can open it again. So the holder keeps a copy of the key away from any network.

**A channel keeps the directory that it was made under**, whatever its owners follow
elsewhere: its members would not agree if they judged with two. They go on with the old one,
and [their clients refuse the new one there](frame.md#the-group). So a channel lives on after a
lost key, and people open new ones under the new key. No person can be revoked in the old one
any more: an administrator takes them out of `admins`, whose devices anyone may let back in,
makes an `internal` channel `restricted`, where any person could do it too, then removes their
devices and the machines of their agents, until none is left: each would still read, and a device
would let the others back in. People leave a `public` channel, where any member lets a device in again. After
a theft, they leave the old channels: the thief can still revoke devices there.

## What a line that counts for nothing costs

It stays in the log, since nothing there is emptied, and everyone reads it once. It uses up no
identifier and no key, and does not change the digest of the lines. The one of
[the log](relay.md#the-digest-of-a-log), which entries cite, goes by it as by any other. The
relay limits what one account can add: see [`agora.relay/0`](relay.md).

A client posts one on purpose, `Ledger::blank`, before it lets pass an entry of a channel that
cites [a line that is not there](client.md#a-line-that-is-not-there).

## After a restore

The relay keeps nothing of Agora when it is restored: the directory starts again in a new
log. The holder of the organisation's key signs a new first line, which names one device in the
list `restorers`. That device posts the earlier lines in their order. Once all of them are back,
the holder signs a `checkpoint`.

Follow the [restore procedure](setup.md#after-a-restore) for the new directory
log. A lost channel log ends that channel. A replacement needs a new log, a
new group and new admissions. Do not copy positions, claims or pending sends
to it. Moving a service while preserving a channel requires its entire log,
including the order, positions and evidence for retries.

- **The earlier lines are those that counted** in the last directory that settled, byte for byte.
  A line that was refused there stays out, even a valid one that came too `early`: posted now by
  the device in charge, it would count, and change every digest after it. Its author posts it
  again after the checkpoint. The `organisation` lines and the checkpoints stay out too: they
  belong to their log.
- **Before signing, the holder compares** the number of lines and their digest with the ones that
  their own client remembers, and asks the others to look too: whoever knows a line that is missing
  gives it. [The steps](setup.md#after-a-restore) are in another page.
- **Until that checkpoint counts, clients let nobody in**, and the only lines of people, agents
  and devices that count are those that this device posts. A line between two earlier ones would
  change every digest after it, and an old line of a stolen device could come before the one
  that revokes it. Everyone else posts theirs after the checkpoint.
- **Nothing new is signed until then, a revocation included.** `Ledger::post` refuses it, even for
  the device in charge: its line would count, and end this log. To take a stolen device out in a
  hurry, finish the restore first: nobody is let into a channel meanwhile, and the checkpoint only
  waits for the lines to be back. If the lines cannot be back soon, whoever runs the relay can
  withdraw the token of that device, which then reads and posts nothing.
- **When that device is lost halfway, the holder names another one**, with one more
  `organisation` line: its `restorers` holds every device named so far in this log, then the new
  one, which goes on where the other stopped. The line counts only when it goes on from the last
  one that counted. So whoever posts an earlier one, even late and for the first time, gives a
  lost device nothing back.
- **When a wrong line counted, this log is over**: no line undoes another. That takes a device in
  charge that a thief holds, or a client that is wrong. The holder signs no checkpoint, and
  whoever runs the relay drops its logs once more, as for a restore. No channel is lost with
  them, since nobody could be let into one.
- A checkpoint gives its log, the number of lines that counted after the first, and their
  digest. It counts only when all three match what the reader has. **So one of the earlier log
  closes nothing**, even halfway through its own lines.
- Those two kinds of line name their log, and the holder signs them for it. Any device may post
  them.
- A client that remembers the earlier directory compares its own digest at the same number of
  lines. It does not follow as long as it knew more lines. When the digests differ, it says so
  and does not follow either: nothing puts a wrong line right once it counts. Its owner
  compares the new checkpoint with a person before it does, as for another key. Then the client
  posts again the lines that it knew and that are not there.

**The digest of the lines** starts at the SHA-384 of the list: the text `agora.directory/0`,
the fingerprint of the organisation's key (48 bytes). Each line that counts gives the SHA-384
of the list: the text `agora.directory/0 line`, the digest before it (48 bytes), the line byte
for byte. The `organisation` lines and the checkpoints are left out, and not numbered: they
belong to one log, and the same people give the same digest in the next one.

## What is refused

A line that breaks a rule **counts for nothing** and changes nothing. Every reader gives the
same reason, the first that applies in this order:

| Reason | When |
|---|---|
| `kind` | The entry is not a `statement` |
| `format` | Another version: the first field starts with `agora.directory/`. The client says that it is out of date |
| `framing` | The payload is not the list this line asks for |
| `malformed` | Not strict JSON, or a field that is missing, null, or not of its type |
| `unknown` | A kind of line that is not in the table |
| `key` | An attached key is not 2592 bytes long, or not the one the line names |
| `early` | After a restore, before the checkpoint: a line other than `organisation` or `checkpoint`, from another device than the last one of `restorers` |
| `signer` | These signers may not sign this line. Also every line before the first |
| `organisation` | The key of another organisation, another log, or `restorers` that do not go on from those named so far |
| `taken` | An identifier or a key that has served already, even in another role, even revoked. Only an agent that gets another machine comes back under its own |
| `absent` | The person, the agent or the device is not in the directory, or is revoked |
| `checkpoint` | The number of lines or their digest differs |
| `signature` | A signature that is not 4627 bytes long, or that does not hold |

The JSON follows [the rules for every body](relay.md#rules-for-every-body), except that an
unknown field is ignored. It is signed all the same.

## What a revocation takes away

- A device revoked signs nothing from that line on: no frame, no line.
- An agent takes its machines with it. A person takes their devices, their agents and the
  machines of those.
- **It is final.** What was revoked comes back under a new identifier, with new keys.
- What it signed before stays valid. When a stolen device let others in, each has to be
  revoked too.
- [A `revocation` in a channel](frame.md) names the number of the line that revokes. It
  covers every device that this line shut out.

A reader answers about a device **at a number of the log**: known at that number, not revoked
yet. The answer never changes afterwards, which is what lets every client reach the same
verdict about an entry that cites this number.
