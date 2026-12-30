# Agora relay for Go

`github.com/iterion-cloud/agora/relay` implements the
[agora.relay/0 contract](https://github.com/iterion-cloud/agora/blob/main/docs/relay.md).
It numbers opaque entries, checks access and positions, accepts retries,
manages the directory and key packages, and implements waits and retention.
It is a library. Mount [the HTTP adapter](relayhttp/README.md) in a host
that supplies the listener, identity policy and rate limiter.

## Embed the relay

Use `NewRelay(store, people, limits)` with a `NewMemoryStore()` for ephemeral
data or `OpenFile(path)` for a single writer. Close the store before changing
versions. A separate lock file stays in place during journal rewrites. After a
failed write, close and reopen the journal before resuming.

The host authenticates the device and supplies a trusted `Caller` with its
organisation, account, device, membership ID and administrator status.
Implement `People` using the host's current memberships and device owners.
The host also enforces request rates, supplies limits and schedules `Sweep`.

Identity cleanup runs immediately by default. Inside a host transaction,
pass `WithAfterCommit(ctx, register)` to `RemoveMember`, `RemoveAccount`
or `RemovePackages`. Register each callback on that transaction attempt
only. Run callbacks after confirmed commit, handle their errors and discard
them on abort, retry or unknown outcome. Browser sign-in, device credentials,
auditing and identity transactions stay in the host.

For several writers, see [the MongoDB store](mongostore/README.md) for
replica set requirements, host transactions and compatibility checks.

## Test the module

Run these commands from this directory with Go 1.26. The Rust workspace
build and tests remain independent.

```sh
GOWORK=off go mod tidy -diff
GOWORK=off go vet ./...
GOWORK=off go test -count=1 -race ./...
```

In this repository the tests read `crates/agora-contract/vectors/{relay,chain}.json`
from the repository root and check the copies in `testdata/` byte for byte.
Refresh both copies from the originals after an intentional contract change.
The copies let the same tests run from the module alone.

`TestFileCompatibility` replays a synthetic Iterion journal, checks grants,
positions and retries, then compares the extended journal byte for byte with
the fixture both readers reopen. Compare `testdata/journal-v0.jsonl` with
Iterion's `pkg/agora/testdata/journal-v0.jsonl` and run the test in both
modules before switching versions.

## Origin

Ported from [Iterion at 24b8175](https://github.com/iterion-cloud/iterion/tree/24b8175ea7adf71ad52f410e5497ecfb9a75774c/pkg/agora)
under the [MIT license](LICENSE), including its store suite. The journal
adapts the locking, atomic write and directory sync routines in
[`pkg/store`](https://github.com/iterion-cloud/iterion/tree/24b8175ea7adf71ad52f410e5497ecfb9a75774c/pkg/store).
Only Windows needs `golang.org/x/sys/windows`, for locking and directory
flushes. Reconcile subsequent Iterion fixes against this revision before
the [integration switches to a released module](https://github.com/iterion-cloud/iterion/issues/4865).
