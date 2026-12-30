# Setting up a device

`agora-setup` holds what brings a person and their devices in. It is a library for Unix: it shows nothing and asks nothing. Agora is experimental: keep synthetic data only.

## A key on paper

Two private keys live on paper: the key of the organisation, and the recovery code of each person. Both are written alike, in 14 groups of 4 signs:

```
000G-40R4-0M30-E209-185G-R38E-1W81-24GK-2GAH-C5RR-34D1-P70X-3RFM-7J6S
```

- **The signs** are the digits and the capitals without I, L, O and U. Each stands for 5 bits, the first ones first.
- **The 56 signs hold 35 bytes**: the seed of ML-DSA-87 (32 bytes), then the first 3 bytes of a SHA-384. That digest covers a list of fields, each preceded by its length in 8 big-endian bytes: the text `agora.code/0`, the kind (`organisation` or `recovery`), the seed.
- **The public key is not on the paper.** `pair` finds it again from the seed.

`paper::read` takes capitals or not, spaces, line breaks and dashes anywhere. It reads O as 0, I and L as 1, and U as V: none of the four is a sign, so nothing else can be meant. Other look-alikes, such as 8 and B, are both signs: the check tells them apart.

| Error | Meaning |
|---|---|
| `Sign` | A sign that no code has, and its group |
| `Length` | Not 56 signs |
| `Other` | A good code, of the other kind |
| `Check` | A sign is wrong, or two are swapped. Nothing tells which |

The check has 24 bits: one wrong code in 16 million passes. The line it signs then counts for nothing, since its key is not in the directory. No error repeats a sign. Each one has its words in English (`Display`) and in French (`french`).

**What you have to do**: show a code once, clear it, and have it typed or pasted again whole before anything is sent. Erase the text that the person typed. What this crate returns erases itself when dropped.

## `setup.json`

One file for each device, beside its vault. A program reads it first, since the name of the vault holds the device.

| Field | |
|---|---|
| `format` | `agora.setup/0` |
| `relay` | The address of the relay: `https://`, a server and a path |
| `account` | The account that the token of the device belongs to |
| `device` | The identifier of the device |
| `organisation` | The fingerprint of the key of the organisation, that a person gave |
| `directory` | The log of the directory |
| `vault` | How the vault opens: `keyring` or `passphrase`. Refuse a vault that asks for another way |
| `token_ends` | When the token ends, in seconds since 1970 |

- **It holds no secret.** Whoever can change it can send the device to another organisation, so the file is 0600 in a folder that is 0700. Anything wider is refused, to read and to write, and so is a link.
- **Every field is there, and no other.** The error names the one that is missing, wrong or unknown. The JSON follows [the rules for every body](relay.md#rules-for-every-body).
- **A new file replaces the old one whole**: written as `setup.next`, synced, then renamed. Nothing reads `setup.next`, and the next writing removes it.
- **One program writes at a time**: the one that holds the vault.

## Sending a line of the directory

`Ledger` [signs a line](core.md), and `enrol::post` sends it. **Keep the signed line on the disk before the first call.** Whatever stops the program, call `post` again with the same one:

1. It reads the directory from its first line, each part twice, and checks that it goes on from the one this device had read (`Less`, `Another`).
2. When the line is there, it answers: the directory, or `Worthless` with the reason of the reader. Another person may have changed the directory since the signature. Sign another line, if it is still wanted.
3. Otherwise it sends the line, and reads again. A relay that says yes without showing the line is `Hidden`.

`enrol::follow` only reads. A new device starts it from `Ledger::new`, with the two values of its invitation.

## Letting someone in

| Who | What they do | What this crate does |
|---|---|---|
| The host | Sends the line `agora-invite:…` | `Invitation::write` |
| The newcomer | Pastes it, draws their keys, and sends back `agora-request:…` | `Invitation::read`, then `Presentation::new` and `send` |
| The host | Pastes the answer | `Request::read`, then `Opened::read` |
| Both | Read the call code aloud: the same on both screens | `call_code`, on each side |
| The host | Accepts | `Opened::enrol` for a person, `Opened::add_machine` for the machine of an agent, then `post` |
| The newcomer | Sees their line in the directory | `follow`, then `close` |

**Between two people, sign nothing before they agree on the call code.** One person who carries both lines between their own machines does not need it.

### The two lines

A name, the version `0`, then the bytes in the signs of the codes, in small letters. The bytes are a JSON document, then the first 5 bytes of the SHA-384 of a list of fields: the text `agora.line/0`, the name with its colon, the document. The last sign is filled with zeros.

| Line | Fields |
|---|---|
| `agora-invite:` | `relay`, `organisation` (the fingerprint of its key), `directory` (the log), `account` (of the host) |
| `agora-request:` | `log`, `deposit` (the digest of what was deposited) |

- **Neither holds a secret.** Whoever changes one on its way is heard on the call.
- Line breaks, spaces, capitals, what a messenger slips in a long word, the text before the line and the quote after it do not count. Words after it do: `Damaged`.
- `Misread` tells an empty text, the other line, another version and a damaged line apart, in English and in French.

### The deposit

The newcomer makes a log for `members`, adds the account of the host, and appends one entry of kind `join`. The payload is a JSON document, whose `kind` is:

| `kind` | Fields |
|---|---|
| `person` | `device`, `level`, `key` and `authority` in base64, `recovery` (the fingerprint of the key of the recovery code) |
| `machine` | `device`, `key` in base64 |

- **Its digest** is the SHA-384 of a list of fields: the text `agora.deposit/0`, the payload byte for byte. The host takes the entry with the digest of the line, wherever it is, and refuses the rest: `Swapped`.
- **`Presentation` holds no secret, and says all that is sent.** Keep it on the disk before `send`. The relay knows its requests again, so a second `send` gives the same line.
- An account that hosts itself is not added: it administers the log already.
- **Every device of both accounts sees this log** among those it can read, until it is closed, and after. It holds no group: a daemon must not take it for a channel.

### The call code

The first 20 bytes of the SHA-384 of a list of fields: the text `agora.call/0`, the fingerprint of the organisation, the digest of the deposit. It is written in 8 groups of 4 signs. The host computes it from their own directory and from the deposit that they read, so a key that the relay changed, or a line that someone changed on its way, gives another code.
