# MongoDB store for the Agora relay

Import `github.com/iterion-cloud/agora/relay/mongostore` in a host with
multiple writers. A host that uses only the [file or memory store](../README.md)
can import the parent package alone. Its build graph excludes the driver.

## Start the store

The supported baseline is Go 1.26, the MongoDB Go driver v2.8.0 and
MongoDB 8.0 running as a replica set. These are the minimum versions tested
here. Use data-bearing members with journaling and a writable majority.
A single-member replica set supports local development. The election test
uses three members.

The host owns the client, the database and their lifetime. Given an open
`*mongo.Database`, initialise the store before accepting requests.

```go
store := mongostore.New(db)
if err := store.EnsureSchema(ctx); err != nil {
    return err
}
service := relay.NewRelay(store, people, limits)
```

Allow index creation at startup. Existing matching indexes are reused.
Treat an index conflict as a startup failure. The unique indexes enforce
one entry per position and one per request within each log.

Reads use the primary with majority read concern. Writes require a journaled
majority. Pass the host's session context through unchanged when a store
operation belongs to a transaction. Otherwise the store opens a causally
consistent session for related reads. See [identity cleanup](../README.md#embed-the-relay)
for post-commit callbacks. Drain requests before disconnecting the client.

## Data compatibility

`mongostore.Collections()` returns the five collections used by the
[original writer](https://github.com/iterion-cloud/iterion/blob/24b8175ea7adf71ad52f410e5497ecfb9a75774c/pkg/agora/mongo.go).
Every row carries `org_id`. Include all five in tenant cleanup and apply
the host's restore policy to them together.

| Collection | Contents |
| --- | --- |
| `agora_logs` | Logs and membership grants |
| `agora_entries` | Ordered entries, positions and retry identities |
| `agora_key_packages` | Published packages and take marks |
| `agora_key_handouts` | Replies to package requests |
| `agora_volumes` | Organisation and account usage |

[The fixture](testdata/iterion-v0.json) contains synthetic rows written
with Iterion's embedded store and the original index definitions. It uses
the grants, first two entries and corresponding volume from the
[shared journal](../testdata/journal-v0.jsonl), plus a package and handout.
Rows use canonical Extended JSON, omitting generated entry IDs. Preserve
index key order when editing the fixture.

`TestMongoCompatibility` loads those rows and indexes before opening the
store. It checks grants, volume, handout and positions, retries an old entry,
appends the third journal entry, then retries it through a fresh client.
When changing the layout, also reopen the extended database with the
original writer and check all three positions and the last request with
`Page` and `Tail`. The CI suite runs independently of Iterion.

## Run the database tests

From the repository root, with Go, Python 3 and Docker on Linux, run

```sh
bash relay/scripts/test-mongo.sh
```

The script creates a disposable replica set on loopback, runs the shared
store suite and checks rollback, indexes, retention and a primary election
with two writers. It fails on missing or skipped cases. It reports test
names and verdicts only. Plain `go test ./...` skips database tests in the
absence of a test URI. Use the script for failover, which changes the primary.
