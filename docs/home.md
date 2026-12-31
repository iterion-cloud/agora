# The home of an agent

An owner and an agent share an encrypted channel, **the home of the agent**: the devices of the
owner, and the machines where the agent runs. What the owner confirms, what they stop and what
they are asked goes through it. The rules are in `crates/agora-contract/src/config.rs` and
`policy.rs`, the vectors in `vectors/homes.json`, `vectors/home-policies.json` and
`vectors/approvals.json`.

## Which channel it is

**Its [policy](policy.md) names the agent, in `home`, and the owner of the agent confirmed it.**
So every machine that is let in knows whose home it is. Like any other channel, a home is known
by its log, so a message of one is never taken for one of another. A channel is the home of the
agent when all of this is true:

- `home` is the identifier of the agent;
- the administrator is the owner of the agent, by the directory. Such a policy has only one, and
  counts only when they confirmed it themselves: nobody else makes a home, nor gives one away;
- every device in the group belongs to that owner or to that agent. Another agent of the same
  owner has its own home: it does not read the drafts of this one.

A client of the owner opens the home when it enrols the agent. **An agent that has no home is
stopped**, and so is one whose home someone else is let into, until they are out.

**Anyone can write the name of an agent in a policy of their own.** That makes no home: a client
shows this channel like any other, and it does not count among the homes of the agent, not even
once only the owner and the agent are left in it.

## What is said there

These are kinds of [`agora.message/0`](message.md). In any other channel they are shown by their
text, and do nothing.

| Kind | From | Body | Meaning |
|---|---|---|---|
| `configuration` | The owner | `active` | What the agent follows: the list of [`agora.config/0`](config.md#what-a-client-follows), in base64 |
| `stop` | The owner, or a machine of the agent | none | The agent stops |
| `draft` | The agent | `channel`, `kind`, `why`, `sources`, `replaces`, `answers` | A message that the owner has to see first |
| `approval` | The owner | `of`, `scope`, `signature` | The owner lets this draft go |
| `decline` | The owner | `of` | The owner does not |

The client of the agent handles them. The agent never gets them in its inbox, so none of them
can pass for something to do. A `note`, a `question` or an `action` of the owner does reach it: this is
how an owner writes to their own agent, whether they name it or not. **What anyone else writes there is
neither told nor shown to the agent**, but for what its sessions write to each other: a home has no
other public.

## What the agent follows

**The order of the log decides.** Every machine reads the same log, so every machine follows
the same configuration, whatever came to it first.

- **An agent without a configuration in force is stopped**: its sessions read, and send nothing.
  Its client still writes what keeps its groups in order, such as a change or a revocation. A
  new machine is stopped too, until a configuration comes.
- **A configuration takes effect when no other configuration, no stop and no new device came
  since `after`.** Of two that were confirmed at the same time, the first in the log holds. The
  other is refused, its owner sees it, and confirms again if they still want it.
- **A configuration cites one of the 1,000 entries before it**, so that a client knows how much of the
  home to keep. An owner whose device is further behind reads on, and confirms again.
- **While someone else is in the home, nothing that the owner says there counts, but a stop.** They
  say it again once that member is out.
- **A stop comes from any member**: the owner on any device, or a machine of the agent where
  someone typed `agora stop`. That machine stops at once, whatever the relay does, and tells
  the others through the home, as soon as it can write there. To stop every agent, a client writes one `stop` in each home.
- **Only a configuration starts the agent again**, with the same file or another. One that was
  confirmed before the stop does not, since the stop came after what its owner had read. A
  machine that was stopped by hand waits for a configuration that comes after its own stop. When it has no
  home then, or one that ends before it shows this stop, the stop goes to the next home, whether this
  machine came in there before that end or after it: its owner confirms there once more. With three homes
  at once, the last one can hear of a stop that another has shown: its owner then confirms once more than
  they have to, and never once less.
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
owner opens a new home, lets in every device of the owner and of the agent, and confirms the
configuration in the same gesture: what was confirmed before names a position of the old log.

**An agent that is in two homes is stopped.** Only its owner can bring that about: two of their
devices may each have opened one. The client says so, and the agent starts again when its owner
has closed one of them, then confirmed in the other. **What was confirmed before does not count any
more**, in either of them: two logs have no order between them, and two machines could follow two
configurations. An owner who confirms too early confirms once more.

## A draft

**Nothing that is written in the home itself is a draft**: its owner reads it there, so the
client asks nothing, not even with `send: ask`. `never`, `hops` and `per_hour` hold.

**One session of the agent tells another nothing there that the owner has to see first.** The other one
would hear it before they do: a text that names it, or an `agora_done` with a `text` on what it had
asked for. The client refuses these when it would have to ask, and the agent sends the text in another
channel, where it is a draft.

When [the client has to ask](config.md#when-the-client-asks), it puts the message in the home
and sends nothing. The text of the draft, its `session`, `to`, `reply_to` and `hops` are those
of the message to send. The body says the rest:

| Field | Meaning |
|---|---|
| `channel` | The identifier of the channel it would go to |
| `kind` | `note`, `question` or `action` |
| `why` | Every reason to ask, each once, at least one: `wider_audience`, `first_contact`, `secret`, and `always` when the owner asks to see everything |
| `sources` | With `wider_audience`, and never without it: from 1 to 256 channels, each once, that were read and that someone in `channel` had no access to. When `channel` is `public`, all that were read, since anyone can come in |
| `replaces` | Optional: the `id` of the last draft of the same text that this home shows, by the same agent. It is over. One that is not there, or that someone else wrote, says nothing |
| `answers` | Only with a `reply_to`, and optional: the number of the entry of `channel` where the agent read the message that it answers |

- **Two messages can have the name that `reply_to` gives**: an `id` [serves again](message.md) 2,000
  entries later. `answers` tells which one the agent read. A client that shows it to the owner looks at
  the author and the `id` of that entry: when they are not those of `reply_to`, `answers` says nothing. A
  number that this client has not read yet is no error. `answers` is absent when the client of the agent
  does not know the entry any more, and nobody can then tell the two apart.
- **An approval is signed.** The signature is the one of the key named `authority` in
  [the directory](directory.md), which signs only what its owner has just confirmed. The key
  that signs entries all day is not enough. It is ML-DSA-87 (FIPS 204), with an empty context:
  4627 bytes, in base64.
- It covers a list of fields, each preceded by its length in 8 big-endian bytes: the text
  `agora.message/0 approval`, the identifier of the agent as text, `scope` as text, and the
  SHA-384 of the message that carries the draft, byte for byte. So it is about one draft of one
  agent, with the text and the channel that the owner saw.
- **`scope` is `once` or `day`.** Both let this draft go, whatever held it, and `once` does
  nothing else. `day` is offered when `wider_audience` is among the reasons.
- **A day answers one question: the wider audience.** For 24 hours from the time of the entry,
  that reason holds no other message while all of this is true: it goes to the same channel, what
  it draws on is among the `sources` of this draft and none of them became `restricted` since, nobody
  is in the channel who was not there when the draft was written, or who left since, and no stop, no
  other configuration and no new device in the home came since the draft was written. **Any other
  reason is looked at for each message, and makes a new draft**: what looks like a secret, a first
  contact, or a `send: ask`, such as the one that the file of a project asked for in the meantime.
- Only the machine that wrote the draft applies a day: the others do not know who was there. For
  a draft whose `why` does not hold `wider_audience`, `day` is worth `once`.
- An approval counts when its author is a device of the owner and the signature holds. Any
  other counts for nothing: `signer`, then `signature`, as [for a configuration](config.md#what-is-refused).
- **The first answer in the log holds**: an `approval` that counts, or a `decline` of the owner.
- **A machine that comes into the home again asks again**: it could have missed the answers. The drafts
  that it had written before are over, and the new ones say in `replaces` which ones.
- **The machine that wrote the draft sends the message**, and no other does. If it is gone, the
  draft stays, and the owner sees that nothing left.
- **An approval lifts an "ask", never a "never".** Before it sends, the machine looks at the
  limits and at the members of the channel again. When it finds a reason to ask that the draft did
  not give, one of its `sources` that became `restricted`, or a reason that still stands with someone
  who came in or came back since, it writes a new draft.
  **The new draft takes the place of the first one**, whose approval counts for nothing from then on,
  and `replaces` names it, so that a client shows only the last one.
  An agent that goes on reading the channels that it had already read can so make its owner answer more
  than once for the same text.
- A stop holds the drafts back, those that were approved too. They go on with the agent.
