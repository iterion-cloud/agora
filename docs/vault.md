# The vault of a machine

`agora-vault` keeps a few small secrets between two runs of a program: the ML-DSA-87 seed of a device, the 32-byte key of its [local stores](client.md), the token of a relay, the key of an organisation at the person who holds it. It is a library for Linux and macOS. It asks no question and prints nothing. Agora is experimental: keep synthetic data only.

```rust
let mut vault = Vault::create(dir, "device dev_…", Key::Keyring)?;
vault.put("seed", &seed)?;
let seed = Vault::open(dir, "device dev_…", Key::Keyring)?.get("seed")?;
```

## The file

A vault is one file named `vault`, in a directory of its own. The directory must be closed to other accounts (0700) and the file is 0600: the crate refuses anything wider. One program at a time holds the directory.

| Bytes | Content |
|---|---|
| 48 | `agora.vault/0 AES-256-GCM HKDF-SHA-384 Argon2id`, then a zero byte |
| 1 | The way: 1 keyring, 2 passphrase, 3 given key |
| 16 | A random identifier, new at each change of key |
| 12 | The cost of Argon2id: KiB of memory, passes, lanes, four bytes each, big-endian |
| 12 | A random nonce, new at each write |
| The rest | Every entry, names included, under one AES-256-GCM |

HKDF-SHA-384 derives the key of the entries from the key of the way, with the identifier as salt. The header and the name of the vault are authenticated. The largest file is 1 MiB.

A write goes to a new file, `vault.next`, which is synced, renamed to `vault`, and made durable by a sync of the directory. Only `vault` is ever read. The next write or opening removes the `vault.next` that an interrupted one left. So a replaced secret is in no file of the directory. The disk may still hold its encrypted blocks, and so may a backup or a snapshot.

## Three ways to open it

The way is written in the header. `Vault::way_of` reads it, so that you know what to ask for. **There is no fallback**: when the way fails, the vault stays closed.

| Way | What opens it | Protects against | Does not protect against |
|---|---|---|---|
| `Keyring` | A random key in the Secret Service of the desktop, or in the login keychain of macOS | A copy of the disk or of the directory, as well as the keyring itself is protected | On Linux, any program of the same account while the keyring is open |
| `Passphrase` | 64 MiB of Argon2id, 3 passes, 4 lanes | A copy of the disk, as far as the passphrase is hard to guess | A weak passphrase; a program that reads it as it is typed |
| `Given` | 32 random bytes from the caller, for instance a systemd credential | A copy of the directory without the key | Whoever reads the place where you keep the key |

None of them protects against an administrator of the machine, or against a program that reads the memory of yours.

A header may ask Argon2id for 64 to 256 MiB, 3 to 12 passes and 4 to 16 lanes. Anything else is refused before any memory is taken.

**`rekey` changes the key, the way, or both, and keeps the entries.** The old key leaves the keyring only once the new file is durable. After a crash, the vault opens with the old key or with the new one: `way_of` tells which when the ways differ. A crash between the two steps can leave in the keyring a key that opens nothing but an old copy of the file. It is labelled `Agora vault`.

`rekey` does not change the secrets themselves. If someone may have had the file and its old key, replace the secrets too.

## What you have to do

- **Make the directory**, 0700, on a local disk, for the vault only. The stores of `agora-client` lock their own.
- **Give each vault a name that no other one has**, such as the identifier of its device, and give the same one each time. It keeps another vault from being opened in its place. It is not stored.
- **Ask for the passphrase yourself**, and judge whether it is good enough. The crate refuses only an empty one. It takes bytes: normalise the text the same way each time.
- **Read the given key yourself**, from `$CREDENTIALS_DIRECTORY` for instance, and make it with a random generator. It is not a place for a passphrase.
- **Wipe your own copies** of what you give. What comes back wipes itself when dropped.
- **Do not call it from an asynchronous task.** On Linux the keyring runs its own small loop on the calling thread, and it can panic or block there. Use a thread for blocking work.

| Error | Meaning |
|---|---|
| `Authentication` | A wrong key, passphrase or name, or an altered file. **Nothing can tell which**, so say both to the person |
| `Format` | Not a vault, or one of another version, cut in its header or with a cost out of bounds |
| `OtherWay` | The header asks for the way it names |
| `KeyringAbsent` | No keyring in this session, as on a server, or no default one |
| `KeyringLocked` | The person has to unlock it first |
| `KeyringRefused` | Any other refusal, with the name or the number of the error |
| `KeyringWithoutKey` | The keyring works but does not have the key: another account, another machine, or a keyring that was reset |
| `Reopen` | The change is in place but may not be durable. Drop the vault and open it again |
| `OldKeyKept` | `rekey` succeeded, and the old key is still in the keyring |
| `Busy`, `Exists`, `Missing`, `OpenToOthers`, `Replaced` | About the directory. As in [the client](client.md), a replaced directory may be an older copy |

## Limits

- **An older copy of the same vault opens**, if its key still does. The file cannot tell its own age.
- **Losing the key loses the entries.** There is no recovery.
- **On Linux the key crosses the session bus as it is.** The only encrypted session of the Secret Service uses a 1024-bit Diffie-Hellman. It would stop nobody: a program that can watch this bus can ask the keyring for the key.
- **A keyring that has to ask a question answers `KeyringLocked` on Linux**: the crate runs no prompt. On macOS the system may show its own dialog, for instance after the program was replaced by a new build.
- Copies in memory are wiped where the crate makes them. The libraries that carry the key of the keyring keep theirs until the memory is used again. Allow neither core dumps nor unencrypted swap.
- An administrator who opens the vault of someone else is not told apart from its owner: only the permissions are checked.

## Dependencies

| Crate | Licence | Why |
|---|---|---|
| `argon2` | MIT or Apache-2.0 | AWS-LC has no Argon2id. From RustCrypto, in Rust |
| `zbus`, Linux only | MIT | D-Bus in Rust, without a C library |
| `security-framework`, macOS only | MIT or Apache-2.0 | The keychain, through the framework of the system |

- `keyring` covers both systems, and brings a hundred crates on Linux for the six calls made here.
- `secret-service` is a layer over the same `zbus`. It compiles its own AES-CBC and Diffie-Hellman even when unused, for 61 crates against 25.
- `dbus-secret-service` is synchronous, and needs the C library libdbus.

`zbus` is asynchronous inside. No maintained D-Bus library in Rust is not, so it runs its own single-threaded loop for the time of a call. No other runtime comes with it.
