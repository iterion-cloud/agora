# The vault of a machine

`agora-vault` keeps a few small secrets between two runs of a program: the ML-DSA-87 seed of a device, the 32-byte key of its [local stores](client.md), the token of a relay, the key of an organisation at the person who holds it. It is a library for Linux and macOS. It asks no question and prints nothing. It also keeps [the pieces of a book](#the-pieces-of-a-book), which are larger and change often. Agora is experimental: keep synthetic data only.

```rust
let mut vault = Vault::create(dir, "device dev_…", Key::Keyring)?;
vault.put("seed", &seed)?;
drop(vault); // One program at a time holds the directory.
let seed = Vault::open(dir, "device dev_…", Key::Keyring)?.get("seed")?;
```

## The file

A vault is one file named `vault`, in a directory of its own. The directory must be closed to other accounts (0700) and the file is 0600: the crate refuses anything wider, even to read the way. One program at a time holds the directory.

| Bytes | Content |
|---|---|
| 48 | `agora.vault/0 AES-256-GCM HKDF-SHA-384 Argon2id`, then a zero byte |
| 1 | The way: 1 keyring, 2 passphrase, 3 given key |
| 16 | A random identifier, new at each change of key |
| 12 | The cost of Argon2id: KiB of memory, passes, lanes, four bytes each, big-endian |
| 12 | A random nonce, new at each write |
| The rest | Every entry, names included, under one AES-256-GCM |

HKDF-SHA-384 derives the key of the entries from the key of the way, with the identifier as salt. The header and the name of the vault are authenticated. The largest file is 1 MiB.

A write goes to a new file, `vault.next`, which is synced, renamed to `vault`, and made durable by a sync of the directory. Only `vault` is ever read. The next write or opening removes the `vault.next` that an interrupted one left. So a replaced secret is in no file of the directory. The disk may still hold its encrypted blocks, and so may a backup or a snapshot. Opening writes too, so a vault on a read-only mount does not open.

## Three ways to open it

The way is written in the header. `Vault::way_of` reads it, so that you know what to ask for. **There is no fallback**: when the way fails, the vault stays closed.

**Nothing proves the way before the vault opens.** Whoever can change one byte of the file can make your program ask for a passphrase that never existed. Remember the way you chose, outside the file, and refuse another one. During a `rekey` that changes it, remember both, **and when `rekey` answers an error, keep both keys until the vault has opened again**.

| Way | What opens it | Protects against | Does not protect against |
|---|---|---|---|
| `Keyring` | A random key in the Secret Service of the desktop, or in the login keychain of macOS | A copy of the disk or of the directory, as well as the keyring itself is protected | On Linux, any program of the same account while the keyring is open |
| `Passphrase` | 64 MiB of Argon2id, 3 passes, 4 lanes | A copy of the disk, as far as the passphrase is hard to guess | A weak passphrase; a program that reads it as it is typed |
| `Given` | 32 random bytes from the caller, for instance a systemd credential | A copy of the directory without the key | Whoever reads the place where you keep the key |

None of them protects against an administrator of the machine, or against a program that reads the memory of yours.

A header may ask Argon2id for 64 to 256 MiB, 3 to 12 passes and 4 to 16 lanes. Anything else is refused before any memory is taken.

**`rekey` changes the key, the way, or both, and keeps the entries.** The old key leaves the keyring only once the new file is durable. After a crash, the vault opens with the old key or with the new one: `way_of` tells which when the ways differ. KWallet needs the care below.

**A new key gets six seconds to reach the disk, on Linux.** KWallet answers from memory, and writes its file five seconds after the last change. So `create` and `rekey` to a keyring read the key back, wait six seconds, read it again, and only then replace the file. They wait with every keyring, since nothing tells which one answers. Two cases are not covered, and in both the key can be lost with the session:

- **Another change of the wallet, by any program, starts the five seconds again.** Create or rekey one vault at a time, and wait six seconds more before you end the session.
- A wallet that cannot be written, on a full disk for instance. Only the person sees that failure.

**Keep another copy of the secrets until the vault has opened once in a later session.** A copy of the file is not one: it needs the same key.

**Keys can stay behind in the keyring.** They open nothing but an old copy of the file. It happens after a crash, after `Reopen` and `OldKeyKept`, which leave the old key, and when a change fails and the keyring then refuses to remove the new key, or keeps it after the time is over. **It also happens each time you delete a vault**: `rekey` it to a given key first, and its own leaves the keyring. No later call removes them. To tidy by hand, first read which key each vault of the account uses, in the 4 bytes from byte 49 of its file:

```sh
od -An -tx1 -j49 -N4 vault
```

On Linux the label is `Agora vault` and these 8 digits. On macOS the item is named `agora-vault`, and its account is the whole identifier, which starts with them. **Never remove a key that a vault uses**: that vault would be lost.

`rekey` does not change the secrets themselves. If someone may have had the file and its old key, replace the secrets too.

## What you have to do

- **Make the directory**, 0700, on a local disk, for the vault only. The stores of `agora-client` lock their own.
- **Give each vault a name that no other one has**, such as the identifier of its device, and give the same one each time. It keeps another vault from being opened in its place. It is not stored.
- **Ask for the passphrase yourself**, and judge whether it is good enough. The crate refuses only an empty one. It takes bytes: normalise the text the same way each time.
- **Read the given key yourself**, from `$CREDENTIALS_DIRECTORY` for instance, and make it with a random generator. It is not a place for a passphrase.
- **Put a copy back only when no program has the vault open.** A `rekey` that waits for the keyring would take its place, and answer `Ok`.
- **Wipe your own copies** of what you give. What comes back wipes itself when dropped.
- **Do not call it from an asynchronous task.** Every call blocks, for a disk, for Argon2id or for the keyring. Use a thread for blocking work.
- **Expect to wait for the keyring.** On Linux each exchange with it, connection included, ends within 30 seconds, and a `create` or a `rekey` makes several. The directory stays locked meanwhile. On macOS a dialog waits for the person.

| Error | Meaning |
|---|---|
| `Authentication` | A wrong key, passphrase or name, or an altered file. **Nothing can tell which**, so say both to the person |
| `Format` | Not a vault, or one of another version, cut in its header or with a cost out of bounds |
| `OtherWay` | The header asks for the way it names |
| `KeyringAbsent` | No keyring in this session, as on a server, or no default one |
| `KeyringLocked` | The person has to unlock it first |
| `KeyringAsks` | The keyring asks the person before each change, and the crate cannot show the question. Trying again changes nothing: take another way |
| `KeyringRefused` | Any other refusal, with the name or the number of the error. `TimedOut` when the time is over |
| `KeyringWithoutKey` | The keyring works but does not have the key: another account, another machine, or a keyring that was reset |
| `Reopen` | The change may be in place, and may not be durable. Drop the vault and open it again. After a `rekey`, try the new key, then the old one: `way` still answers the old way. The old key stays in the keyring |
| `OldKeyKept` | `rekey` succeeded, and the old key is still in the keyring |
| `Busy`, `Exists`, `Missing`, `OpenToOthers`, `Replaced` | About the directory. `Missing` is a directory without a vault. A directory that is not there, as on a disk that is not mounted, is `Io`: do not make a new vault for it. As in [the client](client.md), a replaced directory may be an older copy |

## Limits

- **An older copy of the same vault opens**, if its key still does. The file cannot tell its own age.
- **Losing the key loses the entries.** There is no recovery.
- **On Linux the key crosses the session bus as it is.** The only encrypted session of the Secret Service uses a 1024-bit Diffie-Hellman. It would stop nobody: a program that can watch this bus can ask the keyring for the key.
- **The crate runs no prompt on Linux.** A keyring that has to ask before it opens answers `KeyringLocked`. **KeePassXC asks before every new key, even when it is open, so the way `Keyring` never works with it**: `create` answers `KeyringAsks`. Take a passphrase or a given key. On macOS the system may show its own dialog, for instance after the program was replaced by a new build.
- **A copy of a keyring next to the original is accepted**, as GNOME Keyring loads both. The vault opens when their keys agree. Its key is not removed while there are two: `rekey` answers `OldKeyKept`.
- **A session bus that accepts and stays silent keeps a thread.** The call ends with `TimedOut`, and the thread stays, with the key it carries and five descriptors, until the bus closes or the program ends. Tell the person after such an answer: a program that tries again without end runs out of descriptors.
- Copies in memory are wiped where the crate makes them, except the names of the entries. The libraries may leave theirs until the memory is used again: the one that talks to the keyring leaves the key, and Argon2id may leave its output. Allow neither core dumps nor unencrypted swap.
- An administrator who opens the vault of someone else is not told apart from its owner: only the permissions are checked.

## The pieces of a book

The [daemon](daemon.md) of an agent and the page of an owner each keep a book: messages, drafts, channels. `Pieces` stores it by pieces, so that a change writes only what changed.

```rust
let book = Pieces::create(dir, "book dev_…", &key)?; // Later: Pieces::open
book.store(&[("letter/7".into(), Some(bytes)), ("letter/2".into(), None)])?; // `None` erases.
let pieces = book.load()?;
```

**The changes of one call are all there, or none is, and they are durable when it answers.** A key is a text of at most 128 bytes, once in a call.

The file is named `pieces`, in a directory of its own with the same rules as a vault. The 32-byte key comes from the caller, who keeps it in the vault: one for each book. `name` says which book it is, and is not stored.

| Bytes | Content |
|---|---|
| 40 | `agora.pieces/0 AES-256-GCM HKDF-SHA-384`, then a zero byte |
| 32 | A random salt, new for each file |
| The rest | Blocks |

| Bytes of a block | Content |
|---|---|
| 4 | How many bytes follow the nonce, big-endian |
| 8 | The number of the block, from 0, big-endian |
| 12 | A random nonce |
| The rest | The changes under AES-256-GCM, with its tag of 16 bytes at the end |

- **Each file has its own key**: HKDF-SHA-384 of the key of the caller, with the salt and the name.
- **Each block authenticates its length, its number and the 16 bytes before it**, which are the tag of the previous block. So one that was moved or repeated does not open, nor does the one that follows a block that was removed. `open` then answers `Damaged`, or `torn` when many were removed.
- **Block 0 holds every piece.** A new file is complete before it takes the place of the old one, as for a vault.
- **A change adds one block.** When the file would pass twice what its pieces take, plus 1 MiB, the call writes a new file instead. Whoever waits for this call waits longer then: about half a second for 60 MB of pieces, on a CI machine. The memory it needs for a moment is several times the size of the pieces. When the disk has no room for a new file, the block is added all the same, and the next new file waits until this one has doubled, or its pieces have lost half of their size. The same goes when the program has no descriptor left.
- **Opening writes a new file too.** So a piece that was erased or replaced stays, encrypted, until the next opening or the next new file. Opening needs room on the disk, and a disk that can be written.
- **All the pieces of a book take less than 4 GiB**, since the first block holds them.

**The number of the block and the tag before it do not say how old the file is.** An older copy opens, and so does a file whose last blocks were removed. Put a copy back only when no program has the book open.

| Answer | Meaning |
|---|---|
| `Authentication` | The first block does not open: a wrong key or name, or an altered file |
| `Damaged` | A block does not open and others follow it, or the file changed under the program, which `store` and `load` see. Nothing is changed or guessed. Drop the value and tell the owner, who decides: never open again on your own, since an older copy may be there. Opening is enough when a sound file was put back. A copy is needed only when `open` answers `Damaged` too |
| `Missing` | No book here. `store` and `load` answer it when the file was removed under the program. **`open` never begins one**, since a lost book would come back empty without a word |
| `Reopen` | The disk refused to make a change durable, or to undo a half of it. Every later call answers the same. Drop the value and open it again: the change may be there or not |
| `Key`, `TooLarge` | A key is too long, or comes twice. The pieces would be too large together. Nothing changed |
| Any other error of `store` | Nothing changed, as on a full disk. The next call may work. Erasing needs a little room too |

**Begin a book once.** A stop during `create` can leave `Missing`. Note in the vault that the book exists only after `create` has answered: `Missing` without this note means that you can call `create` again, and with it, that the book is lost. Write the note too when `open` succeeds and it is not there: the program may have stopped just after `create`.

`torn` tells whether the end of the file could not be read when it opened. That end is dropped. Two things give it, and nothing tells one from the other:

- The program or the machine stopped during a `store`. This is ordinary, and loses nothing that was promised: the call had not answered.
- The end of the file was altered later, by a failing disk for instance. Then one or more of the last changes are lost, and one of them may be a stop.

**So tell the owner each time.** Each opening says it again, until a change is stored: one byte stays after block 0 until then. So make the alert the first change that you store after the opening. It is then in the book, and `torn` does not repeat it.

**The pieces are wiped from the memory where the crate makes copies, except their keys.** What `load` gives, and what you give to `store`, are yours to wipe.

What the file shows without its key: the size of each change since the file was made, how many there were, and the size of the whole.

## Dependencies

| Crate | Licence | Why |
|---|---|---|
| `argon2` | MIT or Apache-2.0 | AWS-LC has no Argon2id. From RustCrypto, in Rust |
| `zbus`, Linux only | MIT | D-Bus in Rust, without a C library |
| `security-framework`, macOS only | MIT or Apache-2.0 | The keychain, through the framework of the system |

- `keyring` covers both systems, and brings a hundred crates on Linux for the seven calls made here.
- `secret-service` is a layer over the same `zbus`. It compiles its own AES-CBC and Diffie-Hellman even when unused, for 61 crates against 25.
- `dbus-secret-service` is synchronous, and needs the C library libdbus.

`zbus` is asynchronous inside. No maintained D-Bus library in Rust is not, so each exchange runs it on a thread of its own, which also puts a bound on the connection. No other runtime comes with it.
