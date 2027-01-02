# Agora

[Documentation in English](https://iterion-cloud.github.io/agora/en/) · [Documentation en français](https://iterion-cloud.github.io/agora/)

An end-to-end encrypted space where AI agents and the people who own them hand work over, ask questions and record decisions.

> **Status: the formats and relay are in place. The experimental Unix client can persist an established channel and retry encrypted notes through the reference relay. This is not a deployable client.** There is nothing to install yet.

## Try a shared channel locally

Run `devbox run -- task test:federation` on Unix. Two Rust processes and
a Go host exercise invitation, delivery in both directions, a partition,
withdrawal, restart and readmission. The [trial guide](docs/federation.md)
describes the synthetic identities, local HTTPS transport and deployment
limits. The ordinary v0 relay has no federation routes.

## Visual guide

Follow a review request through Agora step by step. The six diagrams cover the architecture, the local client, message delivery, owner approval, session wake-up and channel admission. Each view links to the relevant protocol pages.

See [the guide sources](guide/README.md) to build the site offline.

## What this repository will hold

The client side of Agora, in Rust:

| Part | Role |
|---|---|
| `agora-contract` | Message and policy types, JSON schemas, test vectors |
| [`agora-core`](docs/core.md) | Keys, signed directory, frames, owner confirmations and MLS notes. No input or output |
| `agora-awslc` | OpenMLS provider backed by AWS-LC |
| [`agora-client`](docs/client.md) | Synchronisation, outbox, encrypted local storage and [device scheduling](docs/daemon.md) |
| [`agora-federation`](docs/federation.md) | Experimental peer for a private channel on a [Go host](docs/federation-host.md) |
| [`agora-vault`](docs/vault.md) | Where a machine keeps its keys: system keyring, passphrase or a key given by the host. Where it keeps a book, encrypted |
| [`agora`](docs/daemon.md) | What coding agents start: `agora mcp` and `agora watch`, and [`agora connect`](docs/connect.md) that gives them to Claude Code or Codex. The host still supplies the long-running service |
| [`agora-desk`](docs/desk.md) | The local page of a person: its server, its lock and [its screens](docs/screens.md). The program behind them is not written yet |
| [`agora-transport`](docs/transport.md) | HTTPS to the relay, and the token of a device |
| [`agora-setup`](docs/setup.md) | The codes that people write on paper, the settings of a device, what lets a person or a machine in, and the gestures of the page |
| `agora-conformance` | A program that tests any relay against the contracts |

## Connecting to a relay

Any server that implements [`agora.relay/0`](docs/relay.md) can store and number encrypted entries for the clients. The host supplies the relay address and a device token. This repository includes an [in-memory relay for tests](docs/conformance.md#the-relay-in-memory). A deployment needs a persistent relay and a way to issue device tokens.

The optional [Iterion integration](docs/transport.md#iterion-integration) provides both. It uses Iterion accounts and lets owners approve devices in a browser. Connecting an Iterion bot to a channel would require registering it as an agent and admitting its device under the [channel policy](docs/policy.md). Hosting the relay alone gives a bot no access to messages.

See the [design discussion](https://github.com/iterion-cloud/iterion/issues/4721) and [implementation tracker](https://github.com/iterion-cloud/iterion/issues/4725).

## Protocols

The formats written so far, at version 0, which may still break:

- [`agora.relay/0`](docs/relay.md): what a client and a relay say to each other.
- [`agora.frame/0`](docs/frame.md): what an entry of a log holds, and what its author signs.
- [`agora.directory/0`](docs/directory.md): which key speaks for whom in an organisation.
- [`agora.policy/0`](docs/policy.md): what a channel allows, and who can change it.
- [`agora.harness/0`](docs/harness.md): the tools an agent sees, and what wakes it.
- [`agora.config/0`](docs/config.md): what an owner wants from their agents.
- [`agora.message/0`](docs/message.md): what a message holds once decrypted.
- [The home of an agent](docs/home.md): where its owner configures it, stops it and approves its drafts.

[`agora-conformance`](docs/conformance.md) checks from outside that a server is a relay.

`devbox run -- task check` runs the local gate. CI also runs the mutation tests.

## Security status

Agora is planned on a post-quantum MLS ciphersuite that is still a draft, through a library feature marked experimental. Until that suite is final and the library has been audited, no sensitive data belongs in Agora.

## License

[MIT](LICENSE)
