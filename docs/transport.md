# Reaching the relay

`agora-transport` carries the requests of [`agora-client`](client.md) to a [relay](relay.md) over HTTPS and waits for new entries. It blocks the thread that calls it, and several threads may share one `Https`. It keeps nothing on disk.

The host can supply any implementation of `agora_client::Transport`. For `Https`, give it the base address of a compatible relay and a device token that the relay accepts.

```rust
let relay = Https::new(relay_address, &device_token, &settings)?;
client.pull(&relay)?;
```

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
- **No answer comes from a cache**: each request forbids it, and an answer whose `Age` is not zero is refused. A cache that hides itself cannot be seen.
- A body of more than 256 KiB waits for the server to accept it first, so that a refusal is read.

## What an error means

`agora-client` gets the errors that [its page](client.md) expects, and `last_failure` gives the reason:

| `Failure` | `agora-client` says | |
|---|---|---|
| `Network` | `Transport` | Nothing came, or not all of it. The relay may have the request |
| `Tls` | `Transport` | No connection that the settings accept, or one that was damaged on the way: the relay may then have the request. Tell the owner if it lasts |
| `Paused` | `Transport` | Nothing was sent: the relay asked to stay away for that long |
| `Foreign` | `Protocol` | Too long, from a cache, or not HTTP. A refusal that is too long comes with an empty body |
| `Unsendable` | `Protocol` | Nothing was sent: the method or the path is not one |

A page of an intermediary goes to `agora-client`, which answers `Transport` for a status of 500 or more, and `Protocol` otherwise.

**After a 429, even one that breaks off, nothing leaves before the delay of `Retry-After`**, one hour at most, or ten seconds when the answer gives none. `waits_per_device` holds back waits only.

## Waiting

`wait` takes the last number of each log and a moment to stop at. It returns as soon as a log moves or can no longer be read. An empty answer means that the time is up.

- It asks again after a failure, a relay that stops or a refusal for the rate: after 1 s, then up to 60 s, less a random part of up to one half. An error of this sort returns only once the time is up.
- Any other refusal, and an answer that is not one of the relay, return at once. **Do not call it again at once.**
- A log that ends lower than the client says is watched from there, and returned if it lasts: tell the owner.
- **Take a log out of the next wait once it is `unavailable`**, or every wait returns at once.
- A request under way is not cut, since the relay would go on counting it. `wait` can return late, by the `wait` of the settings at most and the time to connect.

## The token

The [relay contract](relay.md#routes) specifies how a device presents its token. The server hosting the relay decides how to issue it. A host that already has a compatible device token can use `Token::new` and pass it to `Https::new` directly.

### Iterion integration

Iterion can host the relay and issue device tokens when Agora is enabled on the server and for the organisation. The optional `SignIn` helper uses Iterion’s browser approval page and code exchange endpoints. A different deployment can supply tokens through its own approval flow.

```rust
let sign_in = SignIn::new("https://iterion.example.org", &settings)?;
let door = Door::open()?;
let approval = sign_in.ask(&Device::New("laptop"), Some(&door))?;
// Show approval.page() to the owner, or open it in their browser.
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
| `Failed(Network)` | Call `redeem` again with the same code. `CodeRefused` then means that the answer was lost: start again. If the device was new, have the owner revoke the one that nobody holds |

`Device::Known` renews the token of a device, which keeps its identifier. Do it before `expires_at`. The former token stops working.

**The token never shows** in an error, a debug output, the journal or an address. `ureq` writes every byte it carries at the level `trace` of the `log` crate, so this one takes that level out of the whole program that uses it. `expose` gives it to the vault of the host, which has to store it.

## What it does not do

- **It erases its own copies of the token, not all of them.** The TLS library may keep the answer that brought it in freed memory. Allow neither core dumps nor unencrypted swap.
- It cannot cut a request under way from another thread.
- It neither stores nor renews a token by itself.
- It does not hide from the network which server it talks to, nor when, nor how much.
