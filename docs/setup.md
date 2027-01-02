# Setting up a device

`agora-setup` holds what brings a person and their devices in, and the gestures of the page. It is a library for Unix: it shows nothing and asks nothing. Agora is experimental: keep synthetic data only.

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

The check has 24 bits: one wrong code in 16 million passes. The line it signs then counts for nothing, since its key is not in the directory. **The paper of another organisation is a good code**: `Opened::enrol` answers `OtherPaper`. [The detector of secrets](core.md) knows a code when an agent writes one, whole, or with a sign, a dash or a group missing. It misses about one damaged code in a hundred, and one in twenty when a dash is missing. **It does not see** the groups joined two by two, the two halves without dashes, or a group cut by a line break, and often not a code that lacks two dashes. `paper::read` takes all four. **It holds back for nothing** two call codes one under the other, and often a single one next to a word with a digit, such as a time. No error repeats a sign. Each one has its words in English (`Display`) and in French (`french`).

**What you have to do**: show a code once, clear it, and have it typed or pasted again whole before anything is sent. **Compare it with the one you showed**: an older sheet is a good code too. Or make the deposit with the code that was typed again. Erase the text that the person typed. What this crate returns erases itself when dropped.

## Local profiles

The host gives each profile a permanent local handle and binds it to the organisation
fingerprint verified with a person. Keep track of the current directory log and the
verified mark of each device there. A relay address can change, a host account can
return with another membership, and two [organisation keys](directory.md#the-first-line)
can share a directory log. None of those names alone establishes continuity.

Keep the setup, vault, transport and stores separate by profile and device. Look up a
mark by profile, fingerprint, directory log and device. Resolve channel labels within
the profile and keep the result with each draft. On a switch, show the old drafts as
held and reserve their labels. Never transfer approvals or pending work to the new
profile. The host still remembers what this process read across profiles.

**When adding an index to an existing installation**, stop the old writer. Under the
[store lock](client.md#what-is-stored), check the trusted setup, mark, device, channel
log, group fingerprint and current admission against the existing records. Ask the
owner to verify any missing trust. If the binding cannot be established, leave the
store untouched and block sending. Never fill gaps from a relay answer alone.

Register the binding and labels atomically in a separate local index. Keep the existing
store, positions and outbox in place. After interruption, check again if registration
was incomplete, otherwise reopen only the recorded binding. A rollback must keep one
writer and all holds or stay paused. These are host responsibilities. The profile
handle adds no field to `setup.json` or to a request.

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
- **Read before you write.** `write` refuses to replace an unreadable file or the settings of another device or organisation (`Taken`), even when the device identifier is identical. To start again, first move the whole folder of the old device aside, including `setup.json`, the vault, the mark and the presentation.
- **A new file replaces the old one whole**: written as `setup.next`, synced, then renamed. Nothing reads `setup.next`, and the next writing removes it.
- **One program writes at a time**: the one that holds the vault.

## Sending a line of the directory

`Ledger` [signs a line](core.md), and `enrol::post` sends it. Keep three things on the disk:

- **The `Mark` first, then the line that was signed on that directory.** The mark says which directory this device follows, how far it has read, and which lines counted. A new device starts from `Mark::new`, with the two values of its invitation. `post` and `follow` take the mark and give the next one: write it in the place of the old one, before you sign anything on the directory that came with it. A program without it believes a relay that hides the last lines, a revocation for instance. One program of a device writes it at a time: an older mark written last forgets what the newer one knew.
- **The lines that counted**: `Ledger::earlier`, beside the mark, each time the directory that comes with it is `settled`. During a restore, keep those of before, and [put both aside](#after-a-restore). The relay loses them all when it is restored, and this device may be the only one that knows the last one.
- **The signed line, before the first call.** Whatever stops the program, call `post` again with the same one. Throw the line away once `post` answered with a directory that is `settled`, or with an error for which the table below says so.

`post` does this:

1. It checks that the relay names this log as its directory (`Moved`).
2. It reads the directory from its first line, each part twice, and checks that it goes on from the mark: the position in this log, the number of lines that counted and their digest (`Less`, `Another`).
3. When the line is there and counts, it answers the directory, **whoever posted the line**: after a restore, another device posts it again. **It counted, and may have been undone since**: before a screen says that someone is in, look for their device in the directory that comes with the answer. When the line counts for nothing, the answer is `Worthless`, with the reason of the reader. A [blank line](client.md#a-line-that-is-not-there) never counts: for that one, `post` answers the directory as soon as the line is there.
4. Otherwise it checks that the line was signed for this directory (`Elsewhere`, or `Unsettled` during a restore), sends it, and reads up to the number that the relay gave.

`enrol::follow` only reads. It answers `Stranger` when the log holds something and no first line of this organisation. The holder of the key can still open theirs there: sign the first line on `Ledger::new`, and `post` it.

### After a restore

The directory has another log under the same organisation key, and [its lines are posted again](directory.md#after-a-restore). A [different key](directory.md#when-the-organisations-key-is-lost-or-stolen) requires a newly verified profile. The deposits are gone with the old relay: a newcomer who is not in makes a new `Presentation` and sends the new line.

**Every device but the one in charge** compares the new log with a person, writes it as `directory` in `setup.json`, and goes on with `Mark::moved`. That mark keeps the lines that this device knew, and the relay has to show them all. Until the checkpoint, the marks that `follow` and `post` give still remember the lines of before: a restore that fails leaves nothing in them.

**A wrong line** is one that the device in charge had not kept, and that nobody gave to it. Compare `Ledger::earlier` with the list that it posts: nothing else tells. The answer of another device does not: it may have missed the restore before this one, or have been shown another directory.

**The device in charge**, in this order:

1. Put the old mark **and the lines that were kept** aside, once: when this starts again, take those that are aside. They serve until the checkpoint counts, and what is read meanwhile never takes their place.
2. Look at the new log with `follow` and `Mark::new`. A restored log has no first line of this organisation: the answer is an empty directory, or `Stranger` when someone posted before you.
   - **It is `restoring`**: this restore has begun. Go on with step 3, without the first line.
   - **It is `settled`**: call `follow` with the old mark, `moved` to this log. When it passes, the restore is over. Otherwise stop, and keep what is aside: the relay shows an old log, or the restore lost a line that this device knew, as at the end of this section.
3. Post the first line, then each line that was kept and is not back, in their order, with `Ledger::again` and `post`. `post` reads the whole directory for each line, so a long one takes a while.
4. Ask the others to look, each with their own mark. `Less` means that they know a line that is missing: they give it, it joins the list on the disk, then you post it. **Take only a line of the last directory that was open**, the one that `directory` named in their `setup.json` before they changed it: any other waits for the checkpoint. `Another` tells you to look for a wrong line. If there is one, [this log is over](directory.md#after-a-restore). **If there is none, go on**: that member follows the last part of this section after the checkpoint.
5. Before the holder signs the checkpoint, `Ledger::earlier` is the list, and `follow` with the old mark, `moved` to this log, has to pass. A holder who uses another device does the same there with its own mark.

**A holder who is not in charge** signs the first line on `Ledger::new` with this log, and gives it to the device in charge, which posts it. `post` refuses it from a mark that remembers lines: `Less`.

**When a device still gets `Less` or `Another` after the checkpoint**, the restore lost a line that it knew, or put the lines in another order. Calling again changes nothing. Both hold what the relay shows. Its owner compares it with a person: the number of lines and their digest. **When they differ, stop**: the relay hides a line from one of the two. If this is the directory that everyone follows now:

1. Put the old mark and the lines that this device had kept aside, once.
2. Start from `Mark::new` with this log, and `follow`. **What it shows has to be what was compared.** Write nothing of it in the place of the old ones yet.
3. Post again, with `Ledger::again` and `post`, each line that this device had kept and that the new `Ledger::earlier` does not have. **Do it soon**: when the lost line is a revocation, the device that it took out counts again for everyone.
4. Once each of them is there, or refused for good (`Worthless`), write the new mark and the new lines, and throw away what was aside.

`Mark::new` forgets all that the device knew, so never do this before the comparison.

## Letting someone in

| Who | What they do | What this crate does |
|---|---|---|
| The host | Sends the line `agora-invite:…`, **and keeps it on this device** | `Invitation::write` |
| The newcomer | Pastes it, gets a token for their device, draws their keys, **puts them in the vault**, and sends back `agora-request:…` | `Invitation::read`, then `Presentation::new` and `send` |
| The host | Pastes the answer, and keeps it | `Request::read`, then `Opened::read` |
| Both | Compare the call code, all of it | `call_code`, on each side |
| The host | Accepts, and keeps that they agreed | `Opened::enrol` for a person, `Opened::add_machine` for the machine of an agent, then `post`, then `Opened::entered` |
| The newcomer | Waits for their own line | `follow`, then `entered`, then `close` |

**Between two people, nobody goes on before both agree on the call code.** The host signs nothing. The newcomer installs nothing and follows no directory: their program could be in the organisation of someone else.

**Compare the code for every device whose line went through a messenger or a clipboard**, your own machine too: aloud between two people, from one screen to the other for a machine of your own. Someone else may have written a line in the same place, and a selection that misses the first sign of yours leaves theirs alone: it reads well, and nothing else tells whose it is. **Whoever calls this crate asks for the answer before `enrol` and `add_machine`.** An agent on the same machine as the page has no line to carry, so nothing to compare.

**When the codes differ**, the newcomer closes the log of the deposit and throws away the keys, `setup.json`, the mark, the presentation and the sheet of their recovery code. The token is revoked at the server that gave it. Both start again with a new invitation, sent another way.

**`Presentation::entered` is the only way to say "you are in the directory".** Any member can have a line written about a device whose public key they know, so the device being there proves nothing. `entered` answers whose device it is, once all of this is true:

- the key, the second key, the level and the recovery code are those of the deposit;
- for a person, this line is the one that brought them: the device is not one more of someone else;
- for a machine, its agent belongs to the person of the invitation;
- the device was not revoked since (`Revoked`);
- the directory is open: no restore is under way.

It also says whether the recovery code was replaced since. No code is replaced without a new device in the name of the person. Show it, and ask: "A device came in under your name. Was it you?" If not, **the host revokes the person, and lets them in again as a new one**, with a new device, new keys and a new sheet. Revoking that device is not enough: whoever used the old sheet chose the next code, and can come back with it. `Ledger::devices` gives the devices of a person, and the machines of their agents.

**The host asks the same before a screen says that someone is in**: `Opened::entered`, with the directory that `post` gives.

`Misnamed` means that the line is not the one that this presentation asked for: someone else had the device written, or the person started again with other keys. This presentation is over. Start again with a new device, new keys and a new sheet, and tell the host.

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
- **Two places that begin like the line and differ are refused: `Several`.** One of them may come from someone else. The person pastes only the line that they expect. It is a help and no proof, since a line without its first sign is not counted. A sentence that holds the name of the line changes nothing, unless a digit comes right after the name.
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

## The gestures of the page

A gesture of a person takes several steps: something is signed, sent, and answered from elsewhere. The program can stop between any two of them. `notebook::Notebook` keeps the gestures under way, so that nothing is signed or sent in two ways.

| `Goal` | Its steps |
|---|---|
| `Found` | The first line of the directory, then the line of its first person |
| `Agent` | The keys and the token of the machine; its line; the log of the home; its policy; the machine comes in; its configuration |
| `Channel` | The log; its policy; each device comes in |
| `Settings` | Another configuration for an agent that has its home |

**For each step, the notebook does the same**: it signs if there is something to sign, writes that on the disk, sends it through `World`, and writes the answer. After a cut, `go` sends the same bytes again, with the same request. Someone else gives `World`: the relay, the daemon and the server that gives the tokens. Its rules are on the trait. Two of them hold for every call: **it can come again**, and answers yes when the thing is so already; **it never waits for the network**, but starts the work and answers `Later`, since `go` holds the whole notebook meanwhile.

### Where it is kept

- **In a vault of its own**, that the page opens and gives to `Notebook::open`. **The host picks one fixed name for it**, writes it down, and picks one folder for each account and relay. The notebook knows neither the name nor the way to open it.
- **One value holds it all**, replaced whole at each change, and durable before anything is sent. After `Error::Vault`, drop the notebook and open the vault again.
- **It holds no private key, no token and no code on paper.** It holds public keys, names, the text that was read, and signed lines, policies and configurations. A signed piece can still be sent by whoever reads it.
- **There is a limit**: about a dozen gestures for agents, or fifty channels that wait for someone. A gesture that begins has the room to end. Beyond that, `begin` answers `Full`, and those under way go on. `confirm` has a little more room, for a text that became longer.
- **It keeps neither the mark nor the lines of the directory.** Whoever gives `World` writes them, by [the rules of `post` and `follow`](#sending-a-line-of-the-directory), those of a restore included. **After a restore of the relay, forget the gestures under way, and what `World` keeps of their requests**: both name logs that are gone.
- **An older copy**, from a backup, adds nothing for an agent: the directory shows its machine, the same request gives the same home, and the relay refuses a line that comes again with another content. A gesture that had ended may show again: let it end, or forget it. Settings that are older than what the agent does now are shown again first. **A copy from before a stop does not know it**: an agent that is being added, and has no home yet, then goes on within the ten minutes. For a channel, only `World` knows whom the gesture let in, and a device that was taken out since would come back: **when the memory of `World` comes from a backup too, forget the gestures of channels.**

### What the person confirms

1. Make the `Goal` and show its text. `World::text` gives the same text for the same goal and the same language, as long as the names, the rules and the agent are the same. **For an agent that has its home, it says the last settings that took effect or the last stop, and when.** The text is all that the notebook compares: without that, an agent that was stopped from elsewhere after the click would start again. **A gesture keeps its language**: the text that is shown again is in that one. The language is a short word of the page, such as `fr`, and means nothing here.
2. Give `Notebook::digest`, over the goal and that text, to `begin`, with the time when this program showed the text. **Compute the digest when the text is shown**, not when the button is pressed: a text that changed in between is then `Changed`. **Keep both in the program**: the browser gives the digest back, and never the time. The digest counts for the `Notebook` that gave it, until a stop: a page that opens the notebook again between the text and the click always answers `Changed`.
3. Call `go`, and do what it answers.

**What is confirmed outside the notebook has a digest of the same kind**: one signature and one sending, such as the approval of a draft. `notebook::shown` takes the bytes that say what it is, and the text. Make these bytes with [`Fields`](relay.md) and a name of their own, so that none is ever taken for a `Goal`.

| `Next` | What to do |
|---|---|
| `Done` | All is done. The gesture is no longer in the notebook |
| `Confirm` | Show the text again, then `confirm`. When `Gesture::was_stopped`, [say so with it](#when-the-person-stops-an-agent) |
| `Unlock` | Ask to open the session, and give its device to `go` |
| `Approve` | The owner approves the machine at the server that gives the tokens |
| `Start(device)` | Start Agora on that device |
| `Later` | Call `go` again in a moment |
| `Refused(why)` | Show why. `go` may be called again. When it lasts, `forget` |

**What is not signed ten minutes after the text was shown is confirmed again**, and so is what comes after a text that changed. The same click, sent again, gives no more time. What is signed leaves, however late, unless [the person stops the agent](#when-the-person-stops-an-agent) before. So do the steps that sign nothing: a guest of a confirmed channel comes in days later.

**The ten minutes are those of the clock of the machine**, that the page gives to each call. They go on while the machine sleeps. A clock that is set forward ends them, and so does one that is set to before the text was shown. **One set back by less gives that much more time**: the notebook cannot see it.

### When the person stops an agent

**The page calls `ask_again` first, for that agent or for all of them, and only then sends the stops.** Each gesture for it then answers `Confirm`, whatever its step, and sends nothing until the person confirms again. What was shown before counts for nothing either: a stop does not wait for its turn, so it may overtake a click.

- **The order matters.** With the stops first, an agent that is being added could start after them: it has no home yet, so the stop is written nowhere else. Read which homes there are after `ask_again` too: one may have opened meanwhile.
- **The text that is shown again may be the same, word for word.** `Gesture::was_stopped` says why: the person asked for a stop since they confirmed. Say it with the text, and that to confirm starts the agent. **Do not say that this agent is stopped**: the stop may be for another one, when the notebook does not know yet which agent the gesture adds, or may never have left.
- **After a cut between the two, nothing is stopped.** The agents that ran still run, and settings that had left may still start one. Say that the stop is done only once the stops are written: before that, the person has to stop again.
- **When `ask_again` fails, stop all the same.** It holds for this `Notebook`, and the disk may not have it: call it again once the vault is open again, before any `go`.
- **What had left already may still arrive.** The order of [the home](home.md#what-the-agent-follows) decides then: settings that were signed before the stop do not start the agent after it.
- **A stop from elsewhere goes by the home**, so by the text: another device, or `agora stop` on the machine of the agent. When the agent has no home yet, its machine writes the stop in the home as soon as it is let in, and **a stop from another device does not reach it**. Before that machine has its token, `agora stop` does not know this agent: the person still has to approve it at the server.

### Each gesture

- **Before `Found`, call `follow`.** After `Stranger`, someone else was here first: the text says so, and asks whether it is a colleague. The notebook goes on all the same, since any member can write first in an empty directory. When they come after the click, it asks again, also when the first line has left and its answer is not there yet. Once that answer is there, the second line follows, and nothing comes between them.
- **`Found` loses the key of the organisation at once.** `notebook::found` signs both lines together, then the page drops the key. So before `begin`, in this order: **the keys of the device are in the vault of the page, and both codes were typed again from the paper.** Otherwise the lines name keys that nobody has. The notebook cannot check it. When only the first line was sent, the same paper can begin again, whatever others wrote there meanwhile. So can an older sheet, which opens an organisation of its own: the text says that the directory holds something else.
- **`Agent` asks `World::machine` for the public keys of the machine.** That call stores the keys of the machine first, then asks for the approval, then stores the device that the server gave with its token. After a cut it goes on with these keys and that device: [`Device::Known`](transport.md) asks for the same one again. **The server names a new device in the answer that brings the token.** A cut before that answer is stored leaves a device that nobody holds: the next try makes another one, and the owner revokes the first at the server. It is in no directory and no channel.
- **The name of an agent on this machine leads to one device**, so to one agent, and to one home: the request for the log of the home comes from the identifier of the agent. To add an agent under a name that serves already changes the settings of that one. Once the directory has revoked it, the same name leads to a new device, with new keys.
- **A configuration may come too late**, for `Agent` and for `Settings`: a device, a stop or other settings came in the home after what the owner had read. It never counts then. When the text is still the same, the notebook signs the same file again, as another request; otherwise it answers `Confirm`.
- **A file that no message can hold does not begin** (`Configuration`): above 42 KB or so, less than [what the format allows](config.md).
- **Until its machine is in, an agent has the settings of the gesture that adds it**: `Settings` answers `UnderWay`. A machine never reads what was confirmed before it came in.
- **A channel has a number**, `id`, that the page draws when it shows the text. The same click, sent again, is then the same channel, and lets nobody in twice.
- **A channel is done when every guest is in.** Those who are there come in together, by as few changes as the relay takes, and `go` answers `Start` for one of those who are away, even when others are on their way. This is no error: `Gesture::steps` says "2 of 3", and the channel already serves. The gesture waits, or the person forgets it. One who can never come in, such as a revoked device, is told last. One who came in and was taken out since stays out, whoever had let them in.

### To forget a gesture

`forget` is always allowed. It gives the gesture back, and each step is `Ahead`, `Asked` or `Done`. **Say what remains**: an agent may be in the directory without a home. **`Asked` may still happen**: what was sent can count later. To undo what is done is another gesture.

An agent that is begun again keeps its machine, its identifier and its home, and goes on from there. **A channel that is begun again has another number, so it is another channel**: when its log was made, say so before the person forgets it.

## What to do after an error

`Error::may_pass` tells the errors after which the same call may pass later. Wait a little between two calls.

| Error | What it means | What to do |
|---|---|---|
| `Relay`, no answer | `Transport` | Call again |
| `Relay`, a refusal | Its code is shown, never the text that the relay wrote | After `RateExceeded` or `Draining`, call again. Any other stays: `TokenRefused` asks for a new token, `UnknownLog` for the right log or account, `VolumeExceeded` for whoever runs the relay |
| `Relay`, `Version` | The relay speaks other versions, which are shown | Update this program, or the relay |
| `Relay`, `WrongDevice` | The token is the one of another device | Take the token of this device |
| `Relay`, `Protocol` or `BadPage` | What answers is no relay, or a relay with a fault | Check the address, then tell whoever runs the relay |
| `Unsteady`, `Less` | A server of the relay is behind, or lies. After a restore, some lines are not back yet. `Less` holds the number of lines that the relay shows, and their digest | Call again. When it lasts after the checkpoint of a restore, see [there](#after-a-restore). Otherwise tell the owner |
| `Late` | The relay took the line, and this server does not show it yet | Call again with the same line |
| `Hidden` | The relay shows something else under the number that it gave | Keep the line, tell the owner, and compare the directory with another member |
| `Another` | The lines that this device had read have changed. It holds the number of lines that the relay shows, and their digest | Stop. Compare these two and those of `Mark::read` with what another member has. After a restore, see [there](#after-a-restore). **When both are equal, the lines are the same and only the log differs**, such as the time of an entry: once a member has compared them, `Mark::moved` to this same log lets the device go on. The same when a member has the lines that the relay shows now, and this device had been shown others |
| `Moved` | The relay was restored, or the invitation names a log that someone else fills | Compare the log with a person. After a restore: `directory` in `setup.json`, `Mark::moved`, then the same call |
| `Stranger` | No first line of this organisation is in the directory | A newcomer: the fingerprint of the invitation is wrong, ask for another one. Or nobody has opened the directory yet after a restore: ask the holder. The holder of the key: another organisation was opened here first, ask whether it is a colleague |
| `Unsettled` | No first line yet, or a restore under way. A line that was signed before may still come back | Keep the line, and call again after the checkpoint. **A first line or a checkpoint names its log**: signed before the restore, it never counts here. Throw it away |
| `Elsewhere` | The line was signed before a restore, and is not in the directory that came out of it | Throw it away, and sign another, if it is still wanted |
| `Worthless` | The line is there, and counts for nothing: the directory had changed since the signature | Throw it away, and read the reason: see below |
| `Unsigned` | The same, seen before anything was sent | Read the reason: see below |
| `OtherPaper` | A good sheet, of another organisation | Take the right one |
| `OtherInvitation` | The invitation given is not one that this host sent | Take the one that this device kept. Without it, start again with a new invitation |
| `Empty` | The log of the deposit has nothing yet | Call again |
| `Swapped` | The deposit is not the one of the line | Accept nobody. Ask for the line again by another way |
| `Emptied` | The relay dropped the deposit, which was too old. In the directory, it never may | The newcomer makes a new `Presentation` with the same keys, and sends the new line. For the directory, tell the owner |
| `Misnamed` | The line about this device is not the one that was asked for | A new device, new keys, a new sheet, and tell the host |
| `Revoked` | This device came in as it asked, and was revoked since | Ask the host. Coming back takes a new device, new keys and a new sheet. **The host revokes the person before they come back**: someone else may have chosen their last recovery code |
| `Deposit`, `OtherDevice`, `Machine`, `Person` | The wrong thing was deposited or pasted | Start this step again |

The reasons of `Worthless` and `Unsigned` are those of [the directory](directory.md#what-is-refused):

- **`taken`**: this device, this key or this person is there already. **Ask `Opened::entered`, with the directory that `follow` gives.** An answer whose `owner` is the agent or the person that you wanted means that all is done, and that there is nothing to sign. Another agent: this machine serves that one already, so take another machine. A person under another identifier: an earlier signature let them in, so keep that identifier. `Misnamed` means that the device is there for someone else, **with the same keys**, since they are public: accept nobody, and tell the newcomer. It can also be there from an earlier try of the same person: see below. Nothing there: look for the person with `Ledger::devices`. If it finds any, this identifier has served, so draw another one and sign again. Otherwise the recovery code or a key has served already, so the newcomer needs a new sheet and new keys.
- **`signer`**: this device may not sign this line, now or later: it was revoked, or it is `shared`, or it belongs to someone else. Another signature changes nothing. Use another device, or the recovery code.
- **`absent`**: the person, the agent or the device was revoked since. Ask whether the line is still wanted.

Four cases more:

- **The host changes their mind after an answer was lost.** The line may still come, or count already. Read the directory with `follow`. If the line counts, revoke. If not, throw the line away and look again later: while it is not seen, it can still come.
- **`taken` for a newcomer who starts again on the same device.** An identifier serves once. They take a new device identifier, new keys and a new sheet, since the recovery code has served too. The host lets them in as a new person, and revokes the old one if it is in.
- **`send` after `close`** gives the same line, and nobody is added to the log.
- **`close` after a restore** answers `UnknownLog`: the log is gone with the old relay, and nothing is left to close.

## Limits

- **A device does not agree to the line that names it.** The format of [the directory](directory.md) asks for no signature of its own. So a member who knows its public key before it is in can take it for theirs. `entered` tells the newcomer. `Opened::entered` tells the host, unless the relay hides that line from them: then the newcomer has to tell.
- A second device of a person is not let in by a deposit.
- The notebook has no screen, and nothing implements `World` yet: it is proven over a relay, a daemon and a disk in memory.
