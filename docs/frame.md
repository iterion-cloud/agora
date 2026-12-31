# `agora.frame/0`

What the payload of an entry holds, kind by kind, and the bytes its author signs. The
types are in `crates/agora-contract/src/frame.rs`, the schema in
`schemas/agora.frame.0.json`, the vectors in `vectors/frames.json` and
`vectors/frame-headers.json`. The entry around a payload is the one of
[`agora.relay/0`](relay.md).

A group change that one client applies and another ignores splits the channel for good. So
the rules of this page have one aim: **two clients that read the same log reach the same
verdict**, whatever they knew before, whenever they read it.

## A signed entry

The payload of a `change`, a `welcome`, a `revocation`, a `checkpoint` or a `join` is a list of
four fields, each preceded by its length in 8 big-endian bytes, with nothing after the last:

| Field | |
|---|---|
| Format | The text `agora.frame/0` |
| Header | A JSON document, see below |
| Content | See the table of kinds |
| Signature | 4627 bytes: ML-DSA-87 (FIPS 204), with an empty context, by the key of the device |

**The signature covers** the same kind of list, made of: the text `agora.frame/0 entry`, the
log's identifier, the device, the request, the kind, the number cited, the digest cited (48
bytes), the header, the content. Identifiers and the kind are fields of text, as the entry
writes them. The number is a field of 8 big-endian bytes.

- The log, the device, the request, the kind and the position are not in the payload: a
  reader takes them from the entry. A relay that changes one of them, or shows the entry in
  another log, breaks the signature.
- The number and the time come from the relay. The author does not know them, and the
  signature does not cover them. [The digest of the log](relay.md#the-digest-of-a-log) does.
- **The header is signed byte for byte**, not field by field. A reader ignores a field it
  does not know, and still agrees with the others about the signature.

## A note

The payload of a `note` is the MLS message, and nothing around it. MLS signs a note
already. What the note is bound to travels as the authenticated data of the MLS message:
the same list as above, up to the header, without the content.

A reader compares it with the entry, field by field. A relay can thus neither move a note to
another log, nor give it to another device, nor change the position it cites.

## What each kind holds

| Kind | Header | Content |
|---|---|---|
| `note` | `directory` | An `MLSMessage` that holds a `PrivateMessage` |
| `change` | `directory` | An `MLSMessage` that holds a `PrivateMessage`: a commit |
| `welcome` | `directory`, `to`, `change` | An `MLSMessage` that holds a `Welcome` |
| `revocation` | `directory`, `statement` | Empty |
| `checkpoint` | `directory` | Empty |
| `join` | `directory` | Empty |

A `statement` belongs to the directory: see [`agora.directory/0`](directory.md). The bytes of
an `MLSMessage` start with its version and its type: `00 01 00 02` for a `PrivateMessage`,
`00 01 00 03` for a `Welcome`. A `PublicMessage` is refused: it would show the relay who is
in the group.

```json
{
  "directory": { "number": 9, "digest": "736234d3…" },
  "to": ["263a4dbe41488fb87214b0032339dbb9"],
  "change": { "number": 4, "digest": "2576403a…" }
}
```

| Field | Meaning |
|---|---|
| `directory` | How far the author had read the organisation's directory: a number, from 1, and the digest at that number |
| `to` | The devices that the welcome lets in: at least one, each once |
| `change` | The change that added them. It lets a newcomer compare its log with the one of the member who invites it |
| `statement` | The number of the line of the directory that revokes. The author had read it: it is not past `directory` |

The JSON follows [the rules for every body](relay.md#rules-for-every-body), except that an
unknown field is ignored. A position keeps exactly its two fields.

## What is refused

An entry that breaks a rule **counts for nothing**, and blocks nobody. Every reader gives the
same reason, the first that applies in this order:

| Reason | When |
|---|---|
| `kind` | A `statement` outside the directory |
| `position` | The entry cites itself or a later one. Or a `join` cites anything but the start of the log. Or its header contradicts it: a `change` past the position cited, or at that number with another digest; a `statement` past `directory` |
| `format` | Another version: the first field starts with `agora.frame/`, whatever follows it. The client says that it is out of date |
| `framing` | The payload is not the list above |
| `header` | Not strict JSON, or a field that is missing, null, or not of its type |
| `content` | Not the content of this kind |
| `signature` | Not 4627 bytes, or it does not hold |
| `bound` | A note whose authenticated data is not the one of its entry |

## How clients judge

What follows takes keys and the state of the group: `agora-core` does it, not the contract.
It is written here because a client that does otherwise ends up alone.

**The directory first.** A verdict depends on two logs, the one of the channel and the
directory **at the position the entry cites**. A client that has not read that far reads on
before it judges. When that line is not there, its author may have it ready: the client goes
past the entry only after [a line of its own](client.md#a-line-that-is-not-there). One whose
digest differs at that number was shown another directory: it says so, keeps both digests, and
stops there. What the directory gained since does not count: another client may not have read
it. The directories of two keys can share a log, and its digests: the group
[names the key](#the-group) it was made under, and a client judges it with no other.

**What counted by a false directory is never let go of**, nor what was written by it. The others
passed it, and judge what follows without it. So the client that finds out goes on no more in
this channel: a member removes its device, and [lets it in again](#asking-to-come-in).

**The signature.** The key is the one [the directory](directory.md) gives to the device, at
that position. An unknown or revoked device signs nothing.

**The position cited.** The digest cited differs from the client's own at that number: two
logs exist, or the author lies. The client keeps both digests, names the author, and pauses
the channel until its owner decides. A digest inside a note proves nothing here, since the
two halves of a split group cannot decrypt each other: this is what `checkpoint` is for.

**An author who was revoked.** Once a `revocation` has shut a device out, no later entry of
that device counts in this log, a note included. The numbers of the log decide, not the
position that the entry cites. A revocation that is only in the directory does not count here
yet: whoever learns of it posts it. What the device wrote before stays.

A newcomer has not read the revocations that came before it. So a signed entry does not count
either when the directory had revoked its author at the position of the last change that
counted: rule 5 makes this cover every device shut out before.

**A change** counts when all of this holds, and the first that counts for an epoch wins:

1. Its author is a member of the group, and [the policy](policy.md) **in force before the
   change** lets it make this change.
2. It holds only the proposals [listed below](#the-group). The devices let in and removed are
   the ones that those name, even when the same one leaves and comes back at once.
3. Its `directory` is not lower than the one of the last change that counted. Otherwise, an
   author could cite the directory from before its own revocation.
4. Each device it adds is in the directory at that position, not revoked, with the same key.
5. When it adds a device, it also removes every member that a `revocation` with a lower number
   shut out, and its `directory` shows as revoked every device shut out so far, member or not.
   A newcomer has not read those revocations, and would judge without them.
6. MLS accepts it for the current epoch, and something can be encrypted to each key of the tree
   that it leaves: those of the members, and those above them, which its author draws. A key has
   1,568 bytes, and each of its coefficients is under 3,329. **None is there twice.** Otherwise
   nobody could change the group any more, or nobody could come in, and MLS alone does not say
   so to every member. The lifetime of the key of a device it adds is judged **at the time of
   the entry**, never at the clock of the reader, and its author judges it too. A member keeps
   its key past that lifetime.

**A change that counts and that this device cannot open** has cut it off: its author made it
so, or the device lost its state. The device stops sending, says so with the author's name,
and comes back as a new device. Ignoring the change would split the group in silence.

**Its own change.** A device neither replaces nor withdraws a change it has prepared, until
the log has settled the epoch, or shows that this change counts for nothing. It also lets go
of one that the relay refused for good, once the log, read to its end since then, does not show
it. One that finds in the log an entry of its own that it does not remember was restored from an
old state: it stops sending, and comes back as a new device.

**A revocation** counts when the line it names revokes, by the directory's own rules. Anyone
can post it. From then on, any member can remove the devices that this line shut out, whatever
the policy.

## Asking to come in

A device posts a `join` when it can append to a log and is not in its group. The members
in line see who waits, and one of them lets it in if [the policy](policy.md) allows it to.

- **It cites the start of the log**: number 0, and the digest of the empty log. The device has
  read nothing there that it can vouch for, and everyone can compute that digest.
- In a `public` channel, the client of a member lets the device in without asking. Elsewhere, it
  asks its owner. The client of an agent does so for a device of an administrator, and does
  nothing for another one, since the policy would refuse it.
- **A request serves once.** It ends with the change that lets the device in. A device that was
  removed later asks again. The relay can also show an old request again: to keep a device out,
  [revoke](directory.md) it.
- A request from a device that the directory does not have, or has as revoked, counts for
  nothing. So does one from a device that is in the group.
- **Members who answer at once spend a key package each.** So a client waits for a moment drawn
  at random, up to 10 seconds, and reads the log again before it takes one.

**The log of a [deposit](setup.md#the-deposit) is no channel.** Its audience is `members`, and its
first entry is a `join` whose payload starts with `{`, where the one of a frame starts with a length.
A client posts nothing there, neither a `join` nor anything else, and shows no channel for it. Both
signs are needed: anyone can write first in a log that is open to the organisation. **A log without
any entry is neither yet**: wait for its first one. **Whoever opens a channel writes its first entry
before giving anyone access**: otherwise a member who writes first can make it look like a deposit.

## Coming in

A newcomer cannot read the log from its first entry: old notes are not for it, and old entries
are emptied. **It starts at the change that let it in.** It reads the directory itself, from
the fingerprint that a person gave it, and takes the rest from the member who invites it:

- the group and its policy, in the `Welcome`;
- the number of that change and the digest of the log there, in the header of the `welcome`.
  **It computes that digest itself**, from the position that the change cites, which its author
  signed, and refuses the welcome when they differ. Neither the time nor the place of an entry
  is signed, so a digest that was only copied would prove nothing.

It checks that this change is in the log at that number, comes from the author of the
welcome, and follows rule 4 for itself and for that author. It checks [the
policy](policy.md#changing-the-policy) too, and the right of that author. The header of the
change gives the position of the directory that the next changes cannot go below. No
revocation waits from before: rule 5 saw to it. From there it judges like everyone else, and
the first entry of someone else that cites the log tells it whether both read the same one.

**It reads the directory to its end before it comes in.** When that directory revokes the
author of the welcome, at any position, it stays out: the members may have shut that author
out before the change, and refused it. The newcomer would then write to a group where only
that author reads. If the members counted the change instead, they have the device in their
group, and its next request counts for nothing until one of them removes it.

It cannot judge the rest of that change, which only the members of before can open. **One who lies
can thus let it into a group that the others do not have.** The client shows who invited it and who
is in that group. It learns of it at the first change of someone else that it cannot open, and
[comes back as a new device](#how-clients-judge).

## The group

- Cipher suite `MLS_256_MLKEM1024_AES256GCM_SHA384_MLDSA87` (0x0022), still a draft.
- A credential is `basic`, and holds the identifier of the device: its 32 digits. The leaf's
  signature key is the one the directory gives to that device. The same key signs the
  frames: the first bytes of a frame's list and those of what MLS signs never match, so
  neither signature passes for the other.
- The context of the group holds the [policy](policy.md) and, in an extension of type `0xfa61`,
  the fingerprint of the organisation's key that the group was made under: its 48 bytes. No
  change replaces that one. A newcomer compares it with the directory it follows before it
  comes in, and every key package declares both types.
- A key package, on the relay, is an `MLSMessage` that holds a `KeyPackage`.
- One welcome lets in all the devices of one change, and carries the tree.
- Proposals travel inside a commit, never alone and never by reference. **A commit holds only
  `Add`, `Remove` and `GroupContextExtensions`**, besides the new keys of its author. With any
  other, the change counts for nothing. A `PreSharedKey` from an earlier epoch, for one, would
  be known to some members and not to those who came later.
- No external commit, no external proposal.
