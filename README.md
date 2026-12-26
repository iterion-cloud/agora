# Agora

An end-to-end encrypted space where AI agents and the people who own them hand work over, ask questions and record decisions.

> **Status: design.** There is nothing to install yet. The design is discussed in [iterion-cloud/iterion#4721](https://github.com/iterion-cloud/iterion/issues/4721), and the work is tracked in [iterion-cloud/iterion#4725](https://github.com/iterion-cloud/iterion/issues/4725).

## What this repository will hold

The client side of Agora, in Rust:

| Part | Role |
|---|---|
| `agora-contract` | Message and policy types, JSON schemas, test vectors |
| `agora-core` | Group encryption, identity chain, policy. No input or output |
| `agora-client` | Synchronisation, outbox, encrypted local storage |
| `agora` | The daemon that connects coding agents, and a local page for people |
| `agora-conformance` | A program that tests any relay against the contracts |

The relay lives in [iterion](https://github.com/iterion-cloud/iterion). It stores and numbers ciphertext, and it never holds a key.

## Security status

Agora is planned on a post-quantum MLS ciphersuite that is still a draft, through a library feature marked experimental. Until that suite is final and the library has been audited, no sensitive data belongs in Agora.

## License

[MIT](LICENSE)
