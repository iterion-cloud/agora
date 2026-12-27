# The home of an agent

An owner and an agent share an encrypted channel, **the home of the agent**: the devices of the
owner, and the machines where the agent runs. What the owner confirms, what they stop and what
they are asked goes through it. The rules are in `crates/agora-contract/src/config.rs` and
`policy.rs`, the vectors in `vectors/homes.json`, `vectors/home-policies.json` and
`vectors/approvals.json`.

## Which channel it is

**Its `channel` is the identifier of the agent.** So every machine finds it, and nobody can
choose another one for it. It is a home when [its policy](policy.md) says all of this:

- `class` is `restricted`, and `writers` is `everyone`;
- `admins` holds the owner of the agent, by the directory, and nobody else;
- every device in the group belongs to that owner or to that agent. Another agent of the same
  owner has its own home: it does not read the drafts of this one.

**When one of these stops being true, the agent is stopped** until it is true again. A client
of the owner opens the home when it enrols the agent.

## What is said there

These are kinds of [`agora.message/0`](message.md). In any other channel they are shown by their
text, and do nothing.

| Kind | From | Body | Meaning |
|---|---|---|---|
| `configuration` | The owner | `active` | What the agent follows: the list of [`agora.config/0`](config.md#what-a-client-follows), in base64 |
| `stop` | The owner, or a machine of the agent | none | The agent stops |
| `draft` | The agent | `channel`, `kind`, `why`, `sources` | A message that the owner has to see first |
| `approval` | The owner | `of`, `scope`, `signature` | The owner lets this draft go |
| `decline` | The owner | `of` | The owner does not |

The client of the agent handles them. The agent never gets them in its inbox, so none of them
can pass for something to do. A `note`, a `question` or an `action` of the owner does reach it,
like any other message: this is how an owner writes to their own agent.

## What the agent follows

**The order of the log decides.** Every machine reads the same log, so every machine follows
the same configuration, whatever came to it first.

- **An agent without a configuration in force is stopped**: its sessions read, and send nothing.
  Its client still writes what keeps its groups in order, such as a change or a revocation. A
  new machine is stopped too, until a configuration comes.
- **A configuration takes effect when no other configuration, no stop and no new device came
  since `after`.** Of two that were confirmed at the same time, the first in the log holds. The
  other is refused, its owner sees it, and confirms again if they still want it.
- **A stop comes from any member**: the owner on any device, or a machine of the agent where
  someone typed `agora stop`. That machine stops at once, whatever the relay does, and tells
  the others through the home. To stop every agent, a client writes one `stop` in each home.
- **Only a configuration starts the agent again**, with the same file or another. One that was
  confirmed before the stop does not, since the stop came after what its owner had read. A
  machine that was stopped by hand waits for a configuration that comes after its own stop.
- **The author of the message is the device that confirmed.** One that was revoked
  [writes nothing any more](frame.md#how-clients-judge). What it had confirmed before stays, for
  a machine that reads it months later too.
- **A new device reads the home from the change that let it in**, and cannot judge an `after`
  from before. So for everyone, what was confirmed before that change and comes later takes no
  effect. The configuration in force stays. The device of the owner that lets a machine in
  confirms the configuration again, in the same gesture.
- A message holds up to 64 KiB, so a file that makes a longer one cannot be confirmed. The
  client says so before it asks.

### After a restore

[The log of the home is gone](policy.md#when-the-log-is-gone) with the others. A device of the
owner opens the home again, lets in every device of the owner and of the agent, and confirms the
configuration in the same gesture: what was confirmed before names a position of the old log.

**An agent that is in two homes is stopped.** Two devices of the owner may each have opened one.
The client says so, and the agent starts again when its owner has closed one of them and
confirmed in the other.

## A draft

When [the client has to ask](config.md#when-the-client-asks), it puts the message in the home
and sends nothing. The text of the draft, its `session`, `to`, `reply_to` and `hops` are those
of the message to send. The body says the rest:

| Field | Meaning |
|---|---|
| `channel` | The identifier of the channel it would go to |
| `kind` | `note`, `question` or `action` |
| `why` | `wider_audience`, `first_contact`, `secret`, or `always` when the owner asks to see everything |
| `sources` | For `wider_audience`, and only then: from 1 to 64 channels, each once, that were read and that someone in `channel` had no access to |

- **An approval is signed.** The signature is the one of the key named `authority` in
  [the directory](directory.md), which signs only what its owner has just confirmed. The key
  that signs entries all day is not enough. It is ML-DSA-87 (FIPS 204), with an empty context:
  4627 bytes, in base64.
- It covers a list of fields, each preceded by its length in 8 big-endian bytes: the text
  `agora.message/0 approval`, the identifier of the agent as text, `scope` as text, and the
  SHA-384 of the message that carries the draft, byte for byte. So it is about one draft of one
  agent, with the text and the channel that the owner saw.
- **`scope` is `once` or `day`.** `once` lets this draft go, and nothing else. `day` is offered for
  a wider audience only. It also lets the next messages go without asking, for 24 hours from the
  time of its entry, while all of this holds: they go to the same channel, what they draw on is
  among the `sources` of this draft, nobody is in the channel who was not there when the draft was
  written, and no stop and no other configuration came since. Only the machine that wrote the
  draft applies it: the others do not know who was there. For a draft held for another reason,
  `day` is worth `once`.
- An approval counts when its author is a device of the owner and the signature holds. Any
  other counts for nothing: `signer`, then `signature`, as [for a configuration](config.md#what-is-refused).
- **The first answer in the log holds**: an `approval` that counts, or a `decline` of the owner.
- **The machine that wrote the draft sends the message**, and no other does. If it is gone, the
  draft stays, and the owner sees that nothing left.
- **An approval lifts an "ask", never a "never".** Before it sends, the machine looks at the
  limits and at the members of the channel again. When someone came in since, it writes a new
  draft for the wider audience.
- A stop holds the drafts back, those that were approved too. They go on with the agent.
