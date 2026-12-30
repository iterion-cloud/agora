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
