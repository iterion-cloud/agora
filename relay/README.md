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

Both local stores index entry requests by log. The index points to positions
in the log and survives emptying a body. Opening a journal reconstructs it
from the existing v0 lines. There is no separate index file to recover.

At startup the store locates the last newline by reading backwards in
32 KiB windows. It streams the complete prefix through a 256 KiB reader.
At 512 KiB and above it can decode JSON in parallel, with at most eight
decoders subject to `GOMAXPROCS`. Each holds up to 256 lines or 256 KiB
at a time. The reader buffers a larger complete line in full and waits
for it to be applied before reading another block. The store applies
changes in order. A read failure or an unreadable complete line stops
recovery before any repair.

The file store retains entry metadata and an in-memory reference to each
live payload. Opening still scans and validates the whole committed prefix.
For ordinary single-entry v0 lines it checks the base64 and records its
byte range. Other valid forms use the v0 JSON decoder and a line offset
plus entry index. Reading any one such entry can decode the entire line.
The reference includes a SHA-384 checksum of the range as seen at open or
write time. It catches changes on a subsequent disk read and during rewrite.
It cannot detect changes predating startup or authenticate the journal.

`Page` loads only the entries that fit. `Tail` loads a matching entry.
Both return copies of the file-backed contents. Direct relay append retries
only need metadata. Readers share one exclusive lock on the committed
rows and cache. A slow cache miss can still delay other readers and the
publication of a completed write. The per-file least-recently-used cache holds up to
16 MiB of decoded payload bytes and 8,192 items. Larger items bypass it.
Allow additional memory for the cache bookkeeping, the largest complete
line, temporary buffers, returned pages, live metadata and indexes. The
request index grows with the number of positions including expired ones.
The standalone in-memory store continues to keep its contents in memory.

When given the local store directly, the relay checks each ordinary note
outside the directory against the position and organisation budget under
the writer lock. On file, concurrent notes can share one write and one
sync. The first caller collects up to 16 notes or 8 MiB of payload within a 1 ms
window, outside the store lock. This window only bounds collection. Waiting
for the lock, writing the JSON lines and syncing the file can take longer.
Other stores, including wrappers, retain separate Reserve and Insert calls.

A group keeps the two original v0 lines for each note (reservation, entry).
No new entry or request index update is visible before a successful sync.
The callers then receive their individual positions. A crash before reply
can leave a prefix of the group on disk. A group is not an all-or-nothing
transaction across requests.

During an active journal sync, readers can still use the previous
committed view. The writer holds its own lock from validation through
publication and releases the view lock only for the sync and its timing
callback. The file stays open and the pending suffix remains invisible.
A sync error leaves the old view in place and stops further writes until
reopen. Recovery can find a complete row whose caller received an error.

Admission checks before quota reservation wait for the writer, including
the lookup for a repeated append through a wrapper that forwards the
request context. A waiting writer never holds the view lock. Maintenance
takes its own lock first, then the writer lock, then the view lock.
The background copy releases the last two together.

Give the process permission to open and sync the journal and its parent
directory. At open, the store discards an incomplete final line. It settles
a trailing organisation reservation without a following row by recording
the previous count. A first count is checked against the rows on disk, as a
compacted journal ends with its counts. The recovered file is synced before
serving even a retry. Retry an uncertain append with the original request and
content. Earlier outstanding reservations still rely on Sweep. Recovery
leaves lifetime directory account counts alone.

### Retention and compaction

Run `store.Compact()` from a host background goroutine to reclaim space
occupied by superseded rows and counts. The call returns after publication
or an error. Read and report that result. The store starts no timer or
permanent worker. `Close`, `Sweep` and another `Compact` wait for the current
operation. Ordinary reads and writes can proceed during the bulk copy.

To limit contention with live writes, the host can call
`store.CompactAtRate(96)` instead. The argument is a positive integer in
MiB/s of encoded snapshot output. Choose it for the storage device and
load. Plain `Compact()` has no rate limit. Both calls wait for publication
or an error and share the same maintenance lock.

The first MiB may be written immediately. Before starting another MiB,
the copy waits out the remainder of the previous block's budget, counting
the time spent reading, encoding and writing. If a live append is writing,
syncing or publishing at that boundary, the copy requests at least 2 ms
of rest within the same pause. It never waits for the writer to go idle
and never accumulates credit. The pauses occur outside the store lock.
The operating system controls physical writeback. Allow extra time and
space for concurrent appends when reducing the target. Catch-up, final
publication and the exclusive `Sweep` path remain unpaced.

For optional maintenance, a host can avoid rewriting a large journal
to reclaim a small amount of space. This example requires at least
64 MiB **and** 5% of the current file and limits the copy to 96 MiB/s.

```go
result, err := store.CompactIf(relay.CompactPolicy{
    MinBytes:   64 << 20,
    MinPercent: 5,
    RateMiB:    96,
})
```

Check `err` first. The example values are host choices. A zero threshold
disables that condition. Specify at least one positive threshold. The
percentage is an integer from 0 to 100. A zero rate allows unrestricted
copying. Negative settings are invalid. An in-memory store has no file
and returns a zero result for a valid policy.

To adapt the copy to slow active journal syncs, set
`SyncTarget: 25 * time.Millisecond` alongside a positive `RateMiB`.
With a zero target the budget stays fixed. At each MiB boundary the copy
checks for a sync that took at least the target or has already lasted
that long. A slow completion survives any intervening fast completions.
The copy doubles its time budget per MiB, halving the nominal rate
(96 to 48 MiB/s in this example). It stays there under sustained pressure.
After each quiet 250 ms it removes one eighth of the extra time, at most
one step per boundary, until it reaches the original rate. The signal and
budget live for one compaction. Sync latency can still exceed the target.
In adaptive mode the writer syncs each 8 MiB of the private replacement
before writing the next block. This spreads writeback across the copy.
The wait counts toward pacing time and holds neither the writer lock nor
the read lock. A failure prevents publication and requires reopening the
store. A successful intermediate sync does not publish the replacement.
The final prefix, tail, rename and directory barriers are unchanged. Each
acknowledged foreground group still waits for its own journal sync.
Fixed-rate and unlimited copies keep their previous sync schedule.

A longer copy can increase the suffix to catch up and the wait for other
maintenance. Keep monitoring sync latency and disk headroom.

`JournalBytes` and `ReclaimableBytes` describe the committed file when the
call obtains the locks. The latter is the estimated reduction in file
length, clamped to zero. It allows up to three bytes for an optional final
empty line protecting a count. It excludes later writes, which are copied
unchanged. Neither number measures filesystem blocks or future expiry.
`Compacted` reports a successful replacement. A skip leaves the file,
cache and pending cleanup intact. The policy never suppresses `Sweep`.

The decision takes constant work once the locks are held. Opening counts
canonical entry sizes during replay and measures surviving metadata at
the end. Writes update the estimate after sync. Replacing a metadata row
measures the old and new representations. Ordinary single-entry payloads
reuse the checked line length. Whole-line v0 payload references also keep
a row size per body for replacements. No separate file is required.
`Compact()` and `CompactAtRate` remain unconditional.

Compaction freezes the current entry ranges and payload offsets under
the writer and view locks. It copies metadata maps, sharing immutable row
data. It then releases both locks, rereads the surviving payloads from the open
file, bypasses the cache, streams v0 rows into a temporary file and syncs
it. Budget disk space for both files and concurrent appends, and memory
for both sets of offsets. Live writes still sync to the original file
before acknowledgement. They keep separate offsets for new payloads.
A removal or replacement during the copy leaves cleanup pending.

The compactor copies committed suffixes from the original descriptor.
It can catch up outside the lock three times while more than 256 KiB
remain. The final pause covers the remainder, a check against the bytes
of all synced groups, relocation of new offsets, sync, replacement,
directory sync, reopening and clearing the cache. Under sustained load
the last remainder can exceed 256 KiB. File sync times and the number
of new rows also affect this pause. There is no fixed time bound.

On Linux the compactor also tries to keep a read-only descriptor on
the old file until the store lock is released. This moves the cost of
freeing the old blocks out of the critical section. If that optional
open fails, replacement proceeds without it. The call waits for cleanup
before allowing the next maintenance operation.

The sibling lock spans all these steps. A crash before the rename leaves
the original journal authoritative. The replacement includes every
acknowledged concurrent change in order. A failed append prevents
publication. A failed rewrite stops writes until reopen. Never modify
a file under an open store.

`Sweep` handles retention, expired packages, orphaned handouts, retired
data and volume repairs. It skips replacement if no change is needed.
A retention pass holds the store lock across the scan and any rewrite
so that filtering and recounting take effect together. `Compact` preserves
counts and does not apply retention.

On filesystems with hard links a rewrite creates two additional names,
one for the lock and one for the candidate file. After a successful
reopen under the same lock, cleanup can identify the candidate left
before a rename or the extra link to the published file after a rename.
It never promotes an abandoned candidate. Keep the journal and its
directory private. Do not remove its lock file or manipulate the links
while a store is open. Cleanup is best effort. A volume without hard
links still supports replacement. Unmarked files (including older
temporaries) and ambiguous remnants may need operator inspection.

### Host responsibilities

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

For a disposable load trial, run `go run ./cmd/agora-load`. See the
[workloads, report fields and first measurements](cmd/agora-load/README.md).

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
