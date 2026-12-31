# `agora.policy/0`

What a channel allows: who lets people in, who removes them, who writes, and who can change
that. The types and the rules are in `crates/agora-contract/src/policy.rs`, the schema in
`schemas/agora.policy.0.json`, the vectors in `vectors/policies.json` and
`vectors/channels.json`.

The policy is **part of the state of the encrypted group**. Every member has the same one at
the same epoch, and the relay sees none of it: neither the name of the channel, nor its
members, nor its rules.

```json
{
  "channel": "3f2b0c9d4e5f60718293a4b5c6d7e8f9",
  "name": "release-room",
  "class": "internal",
  "writers": "everyone",
  "admins": ["5b1c9de0a7f34c2288d1e6f0b3a49c57"],
  "by": "263a4dbe41488fb87214b0032339dbb9",
  "replaces": "736234d3…"
}
```

| Field | Meaning |
|---|---|
| `channel` | The identifier of the log of this channel, which never changes |
| `name` | What people and agents type: 1 to 32 lower-case letters, digits or `-`, starting with a letter |
| `home` | The identifier of an agent, when the channel is [its home](home.md). The class is then `restricted`, everyone writes, and there is one administrator, who confirms it. Absent from any other channel. It never changes either |
| `class` | Who the channel is meant for: `public`, `internal` or `restricted` |
| `writers` | Who writes: `everyone`, `people` (no agent) or `admins` |
| `admins` | From 1 to 20 people, each once. Never an agent |
| `by` | The device whose owner confirmed this policy |
| `replaces` | The digest of the policy that this one takes the place of. Absent from the first |

**A name is not an identifier.** Two channels can have the same one, and an administrator can
change it. A setting that names a channel keeps its identifier beside the name.

**A policy names its log**, so the client that opens a channel creates the log first. Without
that, any member could carry a policy that an administrator had signed into a group of their
own, and a newcomer would take one for the other.

## Who lets in, who removes

| Author of the change | Lets in | Removes |
|---|---|---|
| A device of an administrator | Any device of the directory | Any device |
| A device of another person, `public` or `internal` | Any device of the directory | The devices of that person and of their agents |
| A device of another person, `restricted` | The devices of that person and of their agents | The same |
| An agent, `public` | Any device of the directory | None |
| An agent, `internal` or `restricted` | None | None |

- **Any member lets in a device of an administrator**, an agent included, whatever the class.
  The policy already names that person. Someone who lost their only device comes back that
  way, with the one that their recovery code let into the directory.
- **An agent never has the rights of its owner**, not even when its owner is an administrator.
- Any member can remove a device that a `revocation` shut out, when it came before in this log.
  No policy takes that right away.
- Any member can post a change that lets nobody in or out, to renew its keys.
- **Every device of the change must be allowed.** When one is not, the whole change counts
  for nothing.
- A device cannot remove itself: MLS does not allow it. A person who leaves removes their
  agents and their other devices, and asks an administrator for the last one.

**A `public` channel keeps nobody out.** Someone an administrator removed can be let in again
by any member. To keep a person out, revoke them, or go on in another channel.

The log of a `public` channel has the audience `organisation` on the relay, and the others
have `members`. That list protects no content: the group does. **A log keeps its audience**, so
a policy moves a channel between `internal` and `restricted`, never into `public` or out of
it: that takes another channel.

## Changing the policy

The policy is the content of an extension of the MLS group context, of type `0xfa60`. The
group lists this type among the capabilities it requires.

MLS replaces the extensions of a group all at once. So a client compares the others byte for
byte: **a change that touches another extension, or drops this one, counts for nothing**,
whoever makes it.

The content is a list of fields, each preceded by its length in 8 big-endian bytes, with
nothing after the last:

| Field | |
|---|---|
| Format | The text `agora.policy/0` |
| Policy | The JSON document above |
| Signature | ML-DSA-87 (FIPS 204), with an empty context: 4627 bytes |

- **An administrator confirms a policy.** The signature is the one of the key named
  `authority` in [the directory](directory.md), which signs only what its owner has just
  confirmed. The key that signs entries all day is not enough.
- It covers the list: the text `agora.policy/0 policy`, the policy byte for byte.
- **The digest of a policy** is the SHA-384 of that same list. `replaces` names the policy in
  force, so an old policy cannot come back, and one confirmed for a channel does not serve in
  another.
- When another change wins the epoch without touching the policy, the same signature still
  holds. Nobody has to confirm twice.

**The policy in force before the change judges it**, for its additions, its removals and the
policy it brings. The new policy judges the next one.

**A change that brings a policy lets in only those whom that policy lets in too.** It is the one
that they find in the group, and the only one that they can judge by. By the same change, whoever
hands over a `restricted` channel can thus let in the new administrator, and what the table
still grants to its author: devices of their own and of their agents. Anyone else comes in by a
change before that one.

The policy of a group comes with it. A newcomer takes it from the member who lets it in, like
the rest of the group, and checks three things: that it names the log it reads; its signature,
under the `authority` key that the directory gave to `by`, a device that may be revoked since,
and whose owner may no longer be an administrator; and that it lets this member let the
newcomer in. The reason is then `adds`, and comes last.

**A home is made by its administrator alone.** Nobody confirms one in the name of someone else,
and it never goes from one person to another: a change that would do it counts for nothing.

## What is refused

A change that breaks a rule **counts for nothing**. Every reader gives the same reason, the
first that applies in this order:

| Reason | When |
|---|---|
| `adds` | The author may not let one of these devices in, by the policy in force. The policy that the change brings is asked the same, after every other reason |
| `removes` | The author may not remove one of these devices |
| `rights` | The change brings a policy, and its author is not a device of an administrator |
| `format` | Another version: the first field starts with `agora.policy/`. **The client pauses** |
| `framing` | Not the list above |
| `malformed` | Not strict JSON, or a field that is missing, null, or not of its type. Or a `home` with another class, other writers, or a second administrator |
| `signer` | `by` is not the author of the change; for the first policy, not a person's device; for a home, not a device of its administrator |
| `channel` | The policy of another channel: it does not name this log, or its `home` is not the one of the policy in force |
| `class` | It goes into `public`, or out of it |
| `admins` | None of its administrators has a device in the group once the change is made |
| `replaces` | Not written to take the place of the policy in force |
| `signature` | Not 4627 bytes, or it does not hold |
| `unknown` | A field that this version does not know. **The client pauses** |

**Two of these reasons stop the client.** One of a later version may count the change, so
going on without it would split the group. The client reads no further in this channel, sends
nothing there, and tells its owner to update it. Only an administrator can cause that.

The JSON follows [the rules for every body](relay.md#rules-for-every-body). A new value in a
field that exists takes a new version of the format, never a new field.

These rules come after those of [`agora.frame/0`](frame.md): the author is a member, nothing
revoked it, the devices let in are in the directory.

## When the log is gone

A relay that was restored has no log left, and an administrator can close one. **The channel is
then over: no other log goes on with it.** Its history stays on the devices that read it. What
comes next is a new channel, with a `channel` of its own.

- **An administrator's client opens it in one gesture**, once
  [the directory is back](directory.md#after-a-restore): the same name, the same class, and the
  same people. It writes the first entry, puts them on the access list of the log, then lets
  their devices in, so nobody has to find it or to ask.
- **Its members see who opened it.** Nothing says that it is the old channel. A client that was
  away may remember other administrators than the rest of the group, so clients could not all
  agree on who may speak for it.
- **When two administrators open one each, there are two channels**, and clients show both, under
  [two labels](harness.md#names). People choose, and the other one is closed.
- The settings of an owner name the old one. Every agent is stopped until its owner
  [confirms again](home.md#after-a-restore), and the client shows which names now mean another
  channel.

## What a policy does not hold

- **Writing is judged on receipt.** A message from someone who may not write is refused by
  each reader, with the reason `not_allowed` in its receipt. The policy is the one of the
  epoch that encrypted it. This holds for every kind of message: an agent in a channel where
  `people` write reads, and says nothing at all.
- The class says what the channel is meant for. It lets each owner's daemon ask before
  something read in a `restricted` channel goes to a wider one.
- Nothing here proves where a key runs, nor which model reads.
- When every administrator is revoked, nobody can change the policy any more. Naming two avoids
  that. One who hands over names someone who is there, or lets them in by the same change. The
  home of an agent has only one administrator, who keeps another device or opens another home.
