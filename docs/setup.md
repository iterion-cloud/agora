# Setting up a device

`agora-setup` holds what brings a person and their devices in. It is a library for Unix: it shows nothing and asks nothing. Agora is experimental: keep synthetic data only.

## A key on paper

Two private keys live on paper: the key of the organisation, and the recovery code of each person. Both are written alike, in 14 groups of 4 signs:

```
0000-0000-0000-0000-0000-0000-0000-0000-0000-0000-0000-0000-000E-NXVA
```

That one is the recovery code of a seed of zeros. It is an example: use it for nothing.

- **The signs** are the digits and the capitals without I, L, O and U. Each stands for 5 bits, the first ones first.
- **The 56 signs hold 35 bytes**: the seed of ML-DSA-87 (32 bytes), then the first 3 bytes of a SHA-384. That digest covers a list of fields, each preceded by its length in 8 big-endian bytes: the text `agora.code/0`, the kind (`organisation` or `recovery`), the seed.
- **The public key is not on the paper.** `pair` finds it again from the seed.

`paper::read` takes capitals or not, spaces, line breaks, dashes and marks of direction anywhere, and the quotes or the full stop around the code. It reads O as 0, I and L as 1, and U as V: none of the four is a sign, so nothing else can be meant. Other look-alikes, such as 8 and B, are both signs: the check tells them apart.

| Error | Meaning |
|---|---|
| `Sign` | A sign that no code has, and its group |
| `Length` | Not 56 signs |
| `After` | The 56 signs are there, and something else follows |
| `Other` | A good code, of the other kind |
| `Check` | A sign is wrong, or two are swapped. Nothing tells which |

The check has 24 bits: one wrong code in 16 million passes. The line it signs then counts for nothing, since its key is not in the directory. **The paper of another organisation is a good code**: `Opened::enrol` answers `OtherPaper`. [The detector of secrets](core.md) knows a code when an agent writes one, whole or with a part missing, but for about one damaged code in a hundred. It also holds back two call codes one under the other. No error repeats a sign. Each one has its words in English (`Display`) and in French (`french`).

**What you have to do**: show a code once, clear it, and have it typed or pasted again whole before anything is sent. **Compare it with the one you showed**: an older sheet is a good code too. Or make the deposit with the code that was typed again. Erase the text that the person typed. What this crate returns erases itself when dropped.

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
| `token_ends` | When the token ends, in seconds since 1970, or `"never"` |

- **It holds no secret.** Whoever can change it can send the device to another organisation, so the file is 0600 in a folder that is 0700. Both belong to the account that runs the program. Anything else is refused, to read and to write, and so is a link.
- **Every field is there, and no other.** The error names the one that is missing, wrong or unknown. The JSON follows [the rules for every body](relay.md#rules-for-every-body).
- **Read before you write.** `write` refuses to replace the settings of another device (`Taken`), since nothing else names its vault, and a file that it cannot read. To start an arrival again, end `agora up`, then move the whole folder of the old device aside: `setup.json`, the vault, the mark and the presentation.
- **A new file replaces the old one whole**: written as `setup.next`, synced, then renamed. Nothing reads `setup.next`, and the next writing removes it.
- **One program writes at a time**: the one that holds the vault.

## Sending a line of the directory

`Ledger` [signs a line](core.md), and `enrol::post` sends it. Keep two things on the disk:

- **The `Mark` first, then the line that was signed on that directory.** The mark says which directory this device follows, how far it has read, and which lines counted. A new device starts from `Mark::new`, with the two values of its invitation. `post` and `follow` take the mark and give the next one: write it in the place of the old one, before you sign anything on the directory that came with it. A program without it believes a relay that hides the last lines, a revocation for instance.
- **The signed line, before the first call.** Whatever stops the program, call `post` again with the same one. Throw the line away once `post` answered with the directory, or with an error for which the table below says so.

`post` does this:

1. It checks that the relay names this log as its directory (`Moved`).
2. It reads the directory from its first line, each part twice, and checks that it goes on from the mark: the position in this log, the number of lines that counted and their digest (`Less`, `Another`).
3. When the line is there and counts, it answers the directory, **whoever posted the line**: after a restore, another device posts it again. **It counted, and may have been undone since**: before a screen says that someone is in, look for their device in the directory that comes with the answer. When the line counts for nothing, the answer is `Worthless`, with the reason of the reader.
4. Otherwise it checks that the line was signed for this directory (`Elsewhere`, or `Unsettled` during a restore), sends it, and reads up to the number that the relay gave.

`enrol::follow` only reads. It answers `Stranger` when the log holds something and no first line of this organisation. The holder of the key can still open theirs there: sign the first line on `Ledger::new`, and `post` it.

**After a restore**, the directory has another log. Compare the new log with a person, write it as `directory` in `setup.json`, and go on with `Mark::moved`: it keeps the lines that this device knew, and the relay has to show them all. **Only the device in charge of the restore starts from `Mark::new`**, since it posts them. The deposits are gone with the old relay: a newcomer who is not in makes a new `Presentation` and sends the new line.

## Letting someone in

| Who | What they do | What this crate does |
|---|---|---|
| The host | Sends the line `agora-invite:…`, **and keeps it on this device** | `Invitation::write` |
| The newcomer | Pastes it, gets a token for their device, draws their keys, **puts them in the vault**, and sends back `agora-request:…` | `Invitation::read`, then `Presentation::new` and `send` |
| The host | Pastes the answer, and keeps it | `Request::read`, then `Opened::read` |
| Both | Read the call code aloud, all of it | `call_code`, on each side |
| The host | Accepts, and keeps that they agreed | `Opened::enrol` for a person, `Opened::add_machine` for the machine of an agent, then `post` |
| The newcomer | Waits for their own line | `follow`, then `entered`, then `close` |

**Between two people, nobody goes on before both agree on the call code.** The host signs nothing. The newcomer installs nothing and follows no directory: their program could be in the organisation of someone else. One person who carries both lines between their own machines does not need the call.

**When the codes differ**, the newcomer closes the log of the deposit and throws away the keys, `setup.json`, the mark, the presentation and the sheet of their recovery code. The token is revoked at the server that gave it. Both start again with a new invitation, sent another way.

**`Presentation::entered` is the only way to say "you are in the directory".** Any member can have a line written about a device whose public key they know, so the device being there proves nothing. `entered` answers whose device it is, once all of this is true:

- the key, the second key, the level and the recovery code are those of the deposit;
- for a person, this line is the one that brought them: the device is not one more of someone else;
- for a machine, its agent belongs to the person of the invitation;
- the device was not revoked since (`Revoked`);
- the directory is open: no restore is under way.

It also says whether the recovery code was replaced since. Ask the person: "Your recovery code was replaced. Was it you?" If not, someone has their old sheet.

`Misnamed` means that the line is not the one that this presentation asked for: someone else had the device written, or the person started again with other keys. This presentation is over. Start again with a new device and new keys, and tell the host.

**Show the address before you open the browser.** The call comes later than the sign-in, so an invitation that was changed can lead to a false page. Show the address that the invitation gives, and ask the person whether it is the server of their organisation.

**The token** comes before `send`, from the server that signs people in. The invitation gives the address of the relay. For iterion, the relay is at `/api/agora` under the address of the server: [`SignIn::new`](transport.md) takes that address, without this end.

### The two lines

A name, the version `0`, then the bytes in the signs of the codes, in small letters. The bytes are a JSON document, then the first 5 bytes of the SHA-384 of a list of fields: the text `agora.line/0`, the name with its colon, the document. The last sign is filled with zeros.

| Line | Fields |
|---|---|
| `agora-invite:` | `relay`, `organisation` (the fingerprint of its key), `directory` (the log), `account` (of the host), `person` (the host, as the directory names them) |
| `agora-request:` | `log`, `deposit` (the digest of what was deposited) |

- **Neither holds a secret.** Whoever changes one on its way is heard on the call: the code covers every field of the invitation, and the digest of the deposit. The `log` of the answer is not in it: another log with the same deposit gives the same keys.
- Line breaks, spaces, capitals, what a messenger slips in a long word, the text before the line and the quote after it do not count. Words after it do: `Damaged`.
- **Two places that begin like the line and differ are refused: `Several`.** One of them may come from someone else. The person pastes only the line that they expect. A sentence that holds the name of the line changes nothing.
- `Misread` tells an empty text, the other line, another version and a damaged line apart, in English and in French.

### The deposit

The newcomer makes a log for `members`, appends one entry of kind `join`, and adds the account of the host. The payload is a JSON document, whose `kind` is:

| `kind` | Fields |
|---|---|
| `person` | `device`, `level`, `key` and `authority` in base64, `recovery` (the fingerprint of the key of the recovery code) |
| `machine` | `device`, `key` in base64 |

- **Its digest** is the SHA-384 of a list of fields: the text `agora.deposit/0`, the payload byte for byte. The host takes the entry with the digest of the line, among the first 64, and refuses the rest: `Swapped`.
- **`Presentation` holds no secret, and says all that is sent.** Keep it on the disk before `send`. The relay knows its requests again, so a second `send` gives the same line.
- `send` refuses the keys of another device than the one of the token: `OtherDevice`.
- An account that hosts itself is not added: it administers the log already.
- **Every device of both accounts sees this log** among those it can read, until it is closed, and after. **It is no channel.** Its audience is `members`, and its first entry is a `join` whose payload starts with `{`, where the one of a [frame](frame.md) starts with a length. A daemon posts nothing there. A log without any entry is neither yet.

### The call code

The first 20 bytes of the SHA-384 of a list of fields: the text `agora.call/0`, the five fields of the invitation in the order above, the digest of the deposit. The fingerprint and the digest are their 48 bytes, the others are text. The code is written in 8 groups of 4 signs.

- **The host computes it on the invitation as it was sent**, from the disk of this device. Never on one made again: the relay may have two addresses. Never on one pasted back from the messenger: whoever changed it would not be heard. `Opened::call_code` refuses one that names another organisation than the directory of the host (`OtherInvitation`), and can see nothing else.
- **Compare the eight groups.** Whoever changes a line chooses a part of it freely, and finds in a few seconds one whose first group is the same.

## What to do after an error

`Error::may_pass` tells the errors after which the same call may pass later. Wait a little between two calls.

| Error | What it means | What to do |
|---|---|---|
| `Relay`, no answer | `Transport` | Call again |
| `Relay`, a refusal | Its code is shown, never the text that the relay wrote | After `RateExceeded` or `Draining`, call again. Any other stays: `TokenRefused` asks for a new token, `UnknownLog` for the right log or account, `VolumeExceeded` for whoever runs the relay |
| `Relay`, `Version` | The relay speaks other versions, which are shown | Update this program, or the relay |
| `Relay`, `WrongDevice` | The token is the one of another device | Take the token of this device |
| `Relay`, `Protocol` or `BadPage` | What answers is no relay, or a relay with a fault | Check the address, then tell whoever runs the relay |
| `Unsteady`, `Less` | A server of the relay is behind, or lies. After a restore, some lines are not back yet | Call again. When it lasts, tell the owner |
| `Late` | The relay took the line, and this server does not show it yet | Call again with the same line |
| `Hidden` | The relay shows something else under the number that it gave | Keep the line, tell the owner, and compare the directory with another member |
| `Another` | The lines that this device had read have changed. It holds the number of lines that the relay shows, and their digest | Stop. Compare these two and those of `Mark::read` with what another member has |
| `Moved` | The relay was restored, or the invitation names a log that someone else fills | Compare the log with a person. After a restore: `directory` in `setup.json`, `Mark::moved`, then the same call |
| `Stranger` | No first line of this organisation is in the directory | A newcomer: the fingerprint of the invitation is wrong, ask for another one. The holder of the key: another organisation was opened here first, ask whether it is a colleague |
| `Unsettled` | No first line yet, or a restore under way. A line that was signed before may still come back | Keep the line, and call again after the checkpoint |
| `Elsewhere` | The line was signed before a restore, and is not in the directory that came out of it | Throw it away, and sign another, if it is still wanted |
| `Worthless` | The line is there, and counts for nothing: the directory had changed since the signature | Throw it away, and read the reason: see below |
| `Unsigned` | The same, seen before anything was sent | Read the reason: see below |
| `OtherPaper` | A good sheet, of another organisation | Take the right one |
| `OtherInvitation` | The invitation given is not one that this host sent | Take the one that this device kept. Without it, start again with a new invitation |
| `Empty` | The log of the deposit has nothing yet | Call again |
| `Swapped` | The deposit is not the one of the line | Accept nobody. Ask for the line again by another way |
| `Emptied` | The relay dropped the deposit, which was too old. In the directory, it never may | The newcomer makes a new `Presentation` with the same keys, and sends the new line. For the directory, tell the owner |
| `Misnamed` | The line about this device is not the one that was asked for | A new device, new keys, and tell the host |
| `Revoked` | This device came in as it asked, and was revoked since | Ask the host. Coming back takes a new device and new keys |
| `Deposit`, `OtherDevice`, `Machine`, `Person` | The wrong thing was deposited or pasted | Start this step again |

The reasons of `Worthless` and `Unsigned` are those of [the directory](directory.md#what-is-refused):

- **`taken`**: this device, this key or this person is there already. **First look whether the device is in the directory with the keys of the deposit**: then all is done, and there is nothing to sign. Otherwise the newcomer started again on the same device, or a member took it: see `Misnamed`.
- **`signer`**: this device may not sign this line, now or later: it was revoked, or it is `shared`, or it belongs to someone else. Another signature changes nothing. Use another device, or the recovery code.
- **`absent`**: the person, the agent or the device was revoked since. Ask whether the line is still wanted.

Three cases more:

- **The host changes their mind after an answer was lost.** The line may still come, or count already. Read the directory with `follow`. If the line counts, revoke. If not, throw the line away and look again later: while it is not seen, it can still come.
- **`taken` for a newcomer who starts again on the same device.** An identifier serves once. They take a new device identifier and new keys, the host lets them in as a new person, and revokes the old one if it is in.
- **`send` after `close`** gives the same line, and nobody is added to the log.

## Limits

- **A device does not agree to the line that names it.** The format of [the directory](directory.md) asks for no signature of its own. So a member who knows its public key before it is in can take it for theirs. `entered` tells the newcomer. The host sees nothing when the relay hides that line from them: the newcomer has to tell.
- A second device of a person is not let in by a deposit.
