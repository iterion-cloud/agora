# Agora: working in this repository

The design is [iterion#4721](https://github.com/iterion-cloud/iterion/issues/4721), the work is tracked under [iterion#4725](https://github.com/iterion-cloud/iterion/issues/4725), and the relay is decided in iterion's ADR-194. Where a page here and the design differ, the page here is the format; say so on the ticket.

- `devbox run -- task` lists the commands. `devbox run -- task check` is the gate, and CI runs it.
- Code, comments, tests and docs are in English. What a person reads in the product is in their language.
- Work in a worktree under `.claude/worktrees/`, one pull request per ticket. Conventional commits, signed.
- The repository is public: no server name, no person's name, no private project, no path of a machine.

## Rules of `agora-contract`

- No network and no encryption. It goes into phone apps: a new dependency needs a reason written in the pull request.
- **A rule is written four times**: in the types, in the schema, in `docs/`, and as a vector. `scripts/mutants.py` removes it once from the code, the test `every_rule_counts` removes it once from the schema, and both expect a vector to notice.
- CI skips the list of `scripts/mutants.py` when a run whose record it can read has passed for the same inputs. The script works on a copy that holds only the files it names, so a test of the list that opens one more file fails until the file is named there.
- `scripts/vectors.py` is a second implementation on purpose. It never calls the crate, and a digest in a vector never comes from it.
- When a schema cannot see what the types refuse, the vector says why in `blind`.
- Formats are at `/0`: they may break until slice 3. A change of meaning takes a new kind or a new version, never a new field, since readers ignore the fields they do not know.
- The line of a session introduction is shared with a chat room outside Agora. Change it on both sides or not at all.

## Rules of `agora-conformance`

- A promise of `docs/relay.md` has a check, and a line of the relay in memory that `scripts/mutants.py` breaks. What cannot be seen from outside is listed in `NOT_CHECKED` and in `docs/conformance.md`.
- The checks run side by side: each one makes its own logs, and a device publishes key packages for one check only.

## Rules of `agora`

- The standard output of `agora mcp` carries the protocol and nothing else, and the one of `agora watch` only its lines.
- A test starts the real binary, against the daemon without keys of `tests/fake`. What the daemon has to do is in [its page](docs/daemon.md).

## Rules of `agora-core` and `agora-awslc`

- Keep the core independent of the provider. The caller supplies keys and randomness; the core does not read a vault or contact the relay. See [the client core](docs/core.md).
- Exercise the public readers with real signatures. Check the exact rejection reason, not just failure.

- `aws-lc-sys` is built without its default features: `all-bindings` breaks iPhone builds, for the whole dependency graph.
- The cipher suite is a draft and OpenMLS is not audited: nothing here is for sensitive data yet.
