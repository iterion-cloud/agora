# Reaching the relay

`agora-transport` carries the requests of [`agora-client`](client.md) to a [relay](relay.md) over HTTPS and waits for new entries. It blocks the thread that calls it, and several threads may share one `Https`. It keeps nothing on disk.

The host can supply any implementation of `agora_client::Transport`. For `Https`, give it the base address of a compatible relay and a device token that the relay accepts.

```rust
let relay = Https::new(relay_address, &device_token, &settings)?;
client.pull(&relay)?;
```

Keep one endpoint per transport. Bind it to the [local profile](setup.md#local-profiles)
and device that obtained the token. Check the expected account, device and directory
against the trusted setup. A relay answer cannot establish a new organisation
fingerprint. Never follow a channel label, log identifier or address in a message to
choose where to send credentials. When `/versions` offers no compatible version,
stop the affected operation. Do not try another authority or a local channel in its
place. A relay upgrade alone cannot change what an existing group accepts.
Version zero has no foreign principal or cross-operator admission. A future
federated group needs a negotiated client, group and policy version and a new
log. Keep readers that only understand v0 out of that group.

## What the host sets

| `Settings` | Default | |
|---|---|---|
| `authorities` | none | Private authorities, trusted beside the public ones |
| `accept_classical_key_exchange` | no | Also accept a server without a hybrid group, by P-384 alone. Who records the traffic today can read it with a quantum computer later |
| `accept_p256_certificates` | no | Also accept signatures of P-256. Who breaks that curve can pass for the relay and take the token |
| `connect` | 10 s | To find the address, then to connect and agree on keys: each has this limit |
| `answer` | 30 s | Until an answer starts |
| `wait` | 75 s | The same for a wait. **Keep it above the `wait_seconds` of the relay**, or no wait ever ends well |
| `transfer` | 120 s | To send a whole body, and to receive one |
| `answer_bytes` | 16 MiB | The largest answer. A full page is about 11 MiB, and an entry larger than a page comes alone |

## The connection

- **TLS 1.3 only.** The key exchange is `SecP384r1MLKEM1024`, or `X25519MLKEM768` with a server that does not have it. The client sends a key share for the first one alone, so a server that takes what it is given takes the strongest. The second one costs a round trip.
- **`key_exchange` gives the group of the connection that carried the last request.** Show it.
- The ciphers are AES-256-GCM and ChaCha20-Poly1305. A server that has AES-128 alone is refused.
- **The certificate is checked for each connection**, since no session is resumed, against the public authorities built into the program and those of the host. Signatures are RSA, P-384, P-521 or ML-DSA. Many public servers have a P-256 certificate: give the relay a P-384 one rather than changing the setting. RSA keys of 2048 bits are accepted, since public authorities still use them. Whether a certificate was revoked is not looked up.
- No redirection is followed, and the proxy settings of the environment are not read.
- **An answer that a cache kept is refused**: each request forbids it, and the `Age` of the answer to a `GET` is no more than the time that it took to start, and two seconds. A cache that hides itself cannot be seen, nor can one that kept an answer for two seconds.
- A body of more than 256 KiB waits up to 5 s for the server to accept it first, so that a refusal is read. When something on the way knows no such request (`417`), the body leaves without waiting.

## What an error means

`agora-client` gets the errors that [its page](client.md) expects, and `last_failure` gives the reason:

| `Failure` | `agora-client` says | |
|---|---|---|
| `Network` | `Transport` | Nothing came, or not all of it. The relay may have the request |
| `Tls` | `Transport` | No connection that the settings accept, or one that was damaged on the way: the relay may then have the request. Tell the owner if it lasts |
| `Paused` | `Transport` | The relay asked to stay away for that long. Nothing was sent, or something on the way refused it (`417`) |
| `Foreign` | `Protocol` | Too long, from a cache, or not HTTP. A refusal that is too long comes with an empty body |
| `Unsendable` | `Protocol` | Nothing was sent: the method or the path is not one |

A page of an intermediary goes to `agora-client`, which answers `Transport` for a status of 500 or more, and `Protocol` otherwise.

**After a 429, even one that breaks off, nothing leaves before the delay of `Retry-After`**, one hour at most, or ten seconds when the answer gives none. `waits_per_device` holds back waits only.

## Waiting

`wait` takes the last number of each log and a moment to stop at. It returns as soon as a log moves or can no longer be read. An empty answer means that the time is up.

**A wait has no access to the channel stores.** Pass its `Ready` to
[`Client::observe_wait`](client.md#reading) for every affected channel of that
profile and device before any decision to send or act. Keep the maximum for other
logs in their own durable records. A lower number used inside a wait to avoid
repeated immediate answers never changes those records.

One wait names 1 to 256 logs. For more, [rotate the set](daemon.md#following-many-logs)
and use a separate worker for bounded page reads. It must make progress even while
a wait blocks or every hint is lost. No answer establishes freshness while offline.

- It asks again after a failure, a relay that stops or a refusal for the rate: after 1 s, then up to 60 s, less a random part of up to one half. An error of this sort returns only once the time is up. While the relay answers, it is asked again within 4 s.
- Any other refusal, and an answer that is not one of the relay, return at once. **Do not call it again at once.**
- A log that ends lower than the client says is watched from there, and returned if it lasts: tell the owner. Once a server showed it where the client is, only the other server lags, and this wait goes on from there: if the log falls again for good, the next wait tells it.
- **Take a log out of the next wait once it is `unavailable`**, or every wait returns at once. Hold the affected work and keep known restrictions until access and current state can be checked.
- A request under way is not cut, since the relay would go on counting it. `wait` can return late, at most by the `connect` and `transfer` of the settings twice, their `answer` and their `wait`.

## The token

The [relay contract](relay.md#routes) specifies how a device presents its token. The server hosting the relay decides how to issue it. A host that already has a compatible device token can use `Token::new` and pass it to `Https::new` directly.

### Iterion integration

Iterion can host the relay and issue device tokens when Agora is enabled on the server and for the organisation. The optional `SignIn` helper uses Iterion’s browser approval page and code exchange endpoints. A different deployment can supply tokens through its own approval flow.

```rust
let sign_in = SignIn::new("https://iterion.example.org", &settings)?;
let door = Door::open()?;
let approval = sign_in.ask(&Device::New("laptop"), Some(&door))?;
// Show approval.page() to the owner.
let code = door.wait(Instant::now() + Duration::from_secs(600), "You can close this page.")?;
let granted = approval.redeem(&code)?;

let relay = Https::new("https://iterion.example.org/api/agora", &granted.token, &settings)?;
client.pull(&relay)?;
```

The owner approves in a browser, signed in to Iterion. The client draws a secret and shows only its digest in the address of the page (RFC 7636). **Show that address to the owner alone, and keep it out of a journal and of a command line**: while a `Door` waits, whoever reads it can answer in their place, with an account of their own. When you know the account of the owner, compare it with `Granted::account` before you store the token. The browser gets a code, which is worth nothing without the secret, never the token.

- **With a `Door`**, the browser brings the code to a port that only this machine reaches. Whoever does not know the random `state` of the last `ask` is ignored.
- **Without one**, the page shows the code, and the owner pastes it: `Code::new`. The server does not say that the owner refused.

| `NoToken` | What to do |
|---|---|
| `Denied`, `TooLate` | The owner said no, or nothing. Ask again only if they want it |
| `CodeRefused` | A code lives five minutes and serves once. Start again with `ask` |
| `NotEnabled` | Agora is off for this organisation |
| `Failed(Paused)` | Call `redeem` again with the same code after that time |
| `Failed(Foreign)` | Something on the way answered in the place of the server. The code may have served: start again, and tell the owner if it lasts. If the device was new, have them revoke the one that nobody holds |
| `Failed(Network)`, `Failed(Tls)` | Call `redeem` again with the same code. `CodeRefused` then means that the answer was lost: start again. If the device was new, have the owner revoke the one that nobody holds |

`Device::Known` renews the token of a device, which keeps its identifier. Do it before `expires_at`. The former token stops working.

**The token never shows** in an error, a debug output, the journal or an address. `ureq` writes every byte it carries at the level `trace` of the `log` crate. **So the program has to take that level out**, by one line of its `Cargo.toml`: `log = { version = "0.4", features = ["max_level_debug"] }`, or a lower level. Without it, `Https::new` and `SignIn::new` answer `Invalid`. `expose` gives it to the vault of the host, which has to store it.

## What it does not do

- **It erases its own copies of the token, not all of them.** The TLS library may keep the answer that brought it in freed memory. Allow neither core dumps nor unencrypted swap.
- It cannot cut a request under way from another thread.
- It neither stores nor renews a token by itself.
- It does not hide from the network which server it talks to, nor when, nor how much.

## Private shared channel

The [federation trial](federation.md) has its own `SharedHttps` client.
Its constructor requires one private trust anchor, checks the service name,
and excludes public roots. Only two POST operations are available. It accepts
no account token or compatibility flags. It requires TLS 1.3 with P-384 + ML-KEM-1024 and AES-256-GCM,
with no redirects or environment proxy. Existing v0 transport settings
remain independent. Recreate this link on a new pairing.
