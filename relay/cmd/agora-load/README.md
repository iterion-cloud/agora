# Measuring a local relay

Run from the repository root with Go 1.26 available to Task.

```sh
devbox run -- task load -- -devices 1000 -team 100 -global 1 -seconds 5
```

Or build once from `relay/` to keep compilation out of the system measurements.

```sh
go build -o ./agora-load ./cmd/agora-load
./agora-load -help
./agora-load -devices 100 -team 10 -rate 0 -seconds 10
./agora-load -store file -devices 100 -team 10 -rate 10 -seconds 10
./agora-load -store file -devices 100 -team 100 -queue 8 -no-readers
./agora-load -store file -devices 100 -team 100 -writers 16 -queue 8 -backpressure -rate 100 -seconds 60 -drain 60
./agora-load -devices 1000 -team 100 -global 1 -pause 10 -seconds 15
./agora-load -devices 10000 -team 100 -global 1 -rate 100 -seconds 5 -drain 10
./agora-load -devices 10000 -team 100 -warmup 2 -stagger -seconds 8
```

## What runs

One invocation makes one synthetic organisation with one account and device per
reader. Every device follows two logs, the organisation and its team. Team size
must divide the number of devices. For a team spanning the whole organisation
the second log also uses organisation access. Otherwise setup grants each
member access individually. A file trial syncs every grant and can spend
minutes in setup. It uses a fresh temporary directory and removes it on exit.
There is no option for a live URL, an existing journal or a credential.

The Go relay performs access checks, quota checks, appends, waits and page
reads in process. There is one open wait per reader, a 30 s wait limit, one
day of retention, 8 MiB per entry and a 2 GiB organisation quota. No sweeper
runs. The generator rejects a projected journal over 1 GiB, including an
estimate for the growing access lists. This estimate does not cap process
memory, total I/O or free disk space. Ctrl-C interrupts a run. An in-flight
file sync can still finish.

Each append carries opaque synthetic bytes. The first eight bytes identify
the scheduled note. Each reader checks the request, author, log and gapless
positions against that schedule and the returned append position. Each page
is read once. The measurement ends at the relay's read response. It excludes
HTTP, host authentication and rate policy, group formation, MLS, client
double reads, durable inboxes and agent wake-ups. A device count here
establishes no group admission limit.

`-rate` is the total open-loop offer, independent of responses. A fixed seed
reproduces the sequence of authors. Identifiers remain fresh and concurrent
writers can finish out of order. Global writes are spread across blocks of
100 arrivals. For 100 notes/s, 10,000 devices, teams of 100 and 1% global
traffic, expect 99 × 100 + 1 × 10,000 = **19,900 reads/s**. At 100% global
traffic the same writes require **1,000,000 reads/s**. Start small.

By default all readers start together. Keep this case to measure a restart.
With `-stagger`, readers start evenly over the first second of warm-up.
Use `-no-readers` to isolate the write path with the same devices, authors,
logs and grants. In that case there are zero offered deliveries and no wait
or page calls. Choose at most one of `-stagger`, `-pause` and `-no-readers`.

## Reading the JSON

- `offered` and `offered_deliveries` describe the measured schedule. Divide
  by `workload.seconds` for the offered rates. `append.count` and `read.count`
  include completions during drain. `expected_reads` counts only audiences
  of accepted writes. `unread` and `oldest_unread_ms` describe the remainder.
  `read_payload_bytes` counts logical payload, excluding framing.
- Set `-queue` independently of `-writers` to compare worker counts with
  the same buffering. Zero selects twice the number of writers. The report
  includes the effective `workload.queue_capacity`. `peak_queued` samples depth at
  dispatch. By default a saturated queue increments `writer_queue_full`
  without retry. This is the original loss profile.
  `append_failures` includes `rate_refusals`. On interruption or drain timeout,
  `cancelled_before_append` counts undispatched and abandoned jobs.
  `appended_after_cancellation` is a subset of successful appends.
- `append` and `read` start at **scheduled arrival**, including time waiting
  for a writer. Percentiles use completed operations, in microseconds rounded
  up to 1 µs below 1 ms, then 1 ms through 10 s, then 100 ms. The two
  `*_misses_*` counts include every offered write or delivery that did not
  finish below 500 ms or 5 s respectively. These are diagnostic thresholds.
  A read here does not measure time from commit to durable storage.
- `dispatch` measures delay from scheduled arrival to the attempt to enqueue,
  even on a full queue. `queue_wait` runs from that attempt to worker pickup.
  `append_call` times only `Relay.Append`, including retries. The last two
  cover every started call, failures included. Worker preparation such as
  payload allocation is visible in `append` but outside `append_call`.
  The percentiles of individual stages do not add up to a total percentile.
- With `-backpressure`, the sender waits for a slot before presenting the
  next scheduled request. The number of writers, queue capacity, fixed
  arrival times and drain deadline stay the same. The source retains the
  unsubmitted suffix of its finite workload in memory. An outstanding
  blocked send contributes to `queue_wait`. Later arrivals delayed behind
  it accumulate `dispatch` time. Both are included in end-to-end latencies.
  This mode models a producer that can wait. It does not persist the
  synthetic schedule or automatically retry a refusal.
- `writer_blocked` counts measured arrivals that had to wait for a slot,
  including a wait interrupted by cancellation. `writer_blocked_us` sums
  that time. `sender_pending_peak` samples the number of due, unsubmitted
  measured arrivals, including the blocked one. `sender_pending_at_end`
  counts those still at the source at the end of the arrival window (or
  earlier cancellation). `sender_pending_at_stop` is the due suffix left
  when the sender stops, excluding future arrivals. Check
  `cancelled_before_append` for the total left unprocessed, including jobs
  in the queue. These sender counters are zero in the default loss profile.
  Compare the fraction below 500 ms, actual replies before drain and
  outstanding work alongside drops. Waiting can trade loss for latency.
- `append_conflicts` counts competing writes encountered during measured
  appends. One append can encounter several conflicts before it succeeds.
- `file_sync` records calls to the local journal's `Sync`, including failures.
  `file_sync_total_us` sums their wall times before rounding. A sync shared
  by several writers counts once. All file counters are zero for memory and
  MongoDB. They say nothing about the database's own disk waits.
- `file_groups` counts successful note groups, including single notes.
  `file_shared_groups` counts the subset with at least two notes.
  `file_group_notes` totals the notes across all successful groups.
  `file_group_max` is the largest group size. Divide `file_group_notes` by
  `file_groups` when nonzero for the average notes per successful sync.
  File counters exclude setup and groups entirely within warm-up. If a
  group spans warm-up and measurement, the whole group counts once, including
  its warm-up notes. In that case `file_group_notes` can exceed `append.count`.
- Subtract `appended_after_window` from `append.count` for the successes
  that returned before the end of the offer window. `writer_drain_us` is the
  extra time to join the writers after that deadline, excluding the remaining
  reader drain. A larger queue may increase completions during drain alone.
- `setup_ms` ends before the first arrival. `trial_ms`, `wait_calls`,
  `head_reads` (store calls, including polling), `page_reads` and
  `reader_errors` span warm-up, measurement and drain. Latencies and traffic
  totals exclude notes scheduled during warm-up. `warmup_failures` includes
  dropped warm-up jobs. The drain ends when accepted traffic has been read
  or `-drain` expires. Joining outstanding calls can take longer.
- With `-pause N`, one reader in ten waits N seconds before starting. Writers
  continue. `paused_reader_backlog_processed` counts their reads of traffic
  scheduled before reconnection. `last_catchup_ms` measures from reconnection
  to the last such read observed. Check the backlog and exit status before
  interpreting this value. This scenario needs a multiple of ten devices
  and no warm-up.

A zero exit requires a complete trial with no drops, failed operations,
reader errors, cancellation or remaining backlog. Crossing a latency threshold
alone does not fail a run. Keep failed reports too. Aggregates contain no
per-device identifiers, log contents or connection strings.

## First short runs before the local write changes

Local Linux x86-64, Go 1.26.0, 32 logical CPUs, about 62 GiB RAM, temporary
journal on ext4. Other builds and tests shared the machine. One run per row
with the command below, replacing the store and device count. Each offered
500 notes. The table shows p99 of completions in milliseconds, including
drain. Peak RSS covers the generator and relay together.

```sh
/usr/bin/time -f 'real=%e user=%U sys=%S peak_kib=%M' ./agora-load \
  -store memory -devices 10000 -team 100 -global 1 -rate 100 \
  -payload-bytes 1024 -writers 4 -seed 1 -seconds 5 -drain 10
```

| Store | Devices | Appends | Queue full | Reads / offered | Append p99 | Read p99 | Peak KiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| Memory | 100 | 500 | 0 | 50,000 / 50,000 | 2 | 992 | 13,288 |
| Memory | 1,000 | 500 | 0 | 54,500 / 54,500 | 4 | 996 | 26,920 |
| Memory | 10,000 | 500 | 0 | 99,500 / 99,500 | 146 | 1,064 | 158,132 |
| File | 100 | 422 | 78 | 42,200 / 50,000 | 491 | 1,273 | 12,604 |
| File | 1,000 | 198 | 302 | 21,600 / 54,500 | 867 | 1,917 | 26,056 |
| File | 10,000 | 150 | 350 | 34,800 / 99,500 | 1,121 | 2,213 | 150,272 |

All accepted entries reached their expected readers. **All three file runs
failed** because the writer queue filled before append. Reducing the offer
to 20 notes/s for 100 devices yielded 100, 90 and 30 completions out of 100
in three short runs with competing disk activity. A repeat after the large
journal setup had finished gave 94, 100 and 100.

Three further memory runs with 10,000 devices gave 493, 497 and 500 appends
out of 500. The corresponding read counts were 98,800, 99,200 and 99,500.
The first two runs failed too. In every case the difference came from the
bounded queue before submission. Repeat on isolated infrastructure before
making a capacity claim. Inspect scheduling delays and storage separately.

## Earlier P0.1–P0.3 comparison before group commit

The first local write path synced the reservation and the note separately.
P0.3 combined the two lines into one sync per note. The comparison below
used four writers and eight queued jobs, with three runs per profile,
alternating versions. Group commit can now share a sync across notes.

```sh
./agora-load -store file -devices 100 -team 100 -global 1 -rate 100 -writers 4 -queue 8 -seconds 6 -drain 10
./agora-load -store file -devices 100 -team 100 -global 1 -rate 100 -writers 4 -queue 8 -seconds 6 -drain 10 -no-readers
```

In a short comparison on shared ext4 storage with the same stage counters
on both paths, the totals below include drain. The p99 is the median of
three trial p99s, starting at scheduled arrival. The workstation also ran
other tests during the comparison.

| Readers | Syncs per note | Accepted / offered | Before end | Queue full | Append p99 |
|---|---:|---:|---:|---:|---:|
| 100 | 2 | 847 / 1,800 | 813 | 953 | 953 ms |
| 100 | 1 | 1,730 / 1,800 | 1,708 | 70 | 360 ms |
| None | 2 | 982 / 1,800 | 948 | 818 | 701 ms |
| None | 1 | 1,746 / 1,800 | 1,724 | 54 | 259 ms |

Every accepted entry reached its expected readers. Two of the three runs
with readers still dropped offers on the P0.3 path. Storage latency varied
between trials. Test on the intended filesystem before choosing a rate.

To isolate the cost of checking rights and finding an existing request,
run the local microbenchmarks from `relay/`.

```sh
go test -run '^$' -bench '^(BenchmarkSeenBy|BenchmarkMemoryTailInsert)$' -benchmem -count=3 .
```

## Group commit and request indexing

The next sweep used a fresh file for each trial, 100 devices, 100 readers,
1 KiB notes and eight queued jobs throughout. Each row pools three trials
on shared ext4 storage. Use the same seed and queue size when varying the
number of writers. For example, from `relay/`:

```sh
./agora-load -store file -devices 100 -team 100 -global 1 -payload-bytes 1024 \
  -rate 400 -writers 16 -queue 8 -seconds 5 -drain 10 -seed 1
go test -run '^$' -bench '^BenchmarkMemory(Tail|TailInsert|Replay)$' -benchmem -count=3 .
```

The 100/s rows here use ten seconds per trial. All other rows use five.
Throughput counts replies before the end of the arrival window. Accepted
includes drain. A complete trial has no drops or failures.

| Version | Writers | Offered/s | Replies/s | Accepted / offered | Notes/sync | Complete |
|---|---:|---:|---:|---:|---:|---:|
| P0.3 | 4 | 100 | 99.8 | 2,994 / 3,000 | 1.00 | 2/3 |
| Index and groups | 4 | 100 | 100.0 | 3,000 / 3,000 | 1.01 | 3/3 |
| P0.3 | 4 | 300 | 76.2 | 1,178 / 4,500 | 1.00 | 0/3 |
| Index only | 4 | 300 | 71.9 | 1,114 / 4,500 | 1.00 | 0/3 |
| Index and groups | 4 | 300 | 214.7 | 3,237 / 4,500 | 3.58 | 0/3 |
| Index and groups | 4 | 600 | 343.7 | 5,188 / 9,000 | 3.87 | 0/3 |
| Index and groups | 16 | 400 | 399.1 | 6,000 / 6,000 | 3.11 | 3/3 |
| Index and groups | 16 | 600 | 596.5 | 8,970 / 9,000 | 4.81 | 1/3 |
| Index and groups | 16 | 800 | 789.5 | 11,873 / 12,000 | 6.02 | 0/3 |
| Index and groups | 16 | 1,600 | 1,230.1 | 18,514 / 24,000 | 10.94 | 0/3 |

With four writers the first sweep dropped offers in every trial from
250/s through 600/s, and intermittently below that. In three separate
five-second trials at 100/s, the new path accepted 1,334/1,500 against
1,451/1,500 for P0.3. All 166 drops on the new path came from one trial
with a sync p99 of 307 ms. Even at 100/s, size for stalls and check the
tail latency on the target disk. The sixteen-writer sweep also saw faster
syncs. Increasing writers allows more in-flight calls at constant queue
size. These short trials do not establish sustainable rates.

In a follow-up alternating four and sixteen writers at 800/s, mean sync
times were closer (4.57 and 4.84 ms). Replies before drain rose from 612
to 777/s and queue drops fell from 2,783 to 324 out of 12,000 offers each.
At 400/s the same comparison gave 30 and zero drops out of 6,000. Across
the entire sweep, all submitted calls succeeded and every accepted note
reached all expected readers by the end of drain.

At 50,000 entries the median time to look up an absent request fell
from 348 µs to 96 ns. Replaying those already decoded entries into a
preallocated slice rose from 3.2 to 17.9 ms with 3.49 MB more cumulative
allocations. The replay benchmark excludes file I/O and JSON decoding.

## Repeatable campaign

Start with idle, then keep 100 notes/s and vary one dimension at a time.
Use 100, 1,000 and 10,000 devices, teams of 10, 100 and all devices, global
shares of 0, 1, 10 and 100 percent, then sweep rate. On a dedicated host run
three repetitions with `-warmup 300 -seconds 1800` for 1 KiB. Shorten runs
for 16 KiB to fit the journal budget. For recovery use `-pause 600 -seconds 900`
and check progress while new traffic continues. Keep the seed, revision,
CPU, RAM, filesystem, storage, process CPU time, peak RSS and JSON together.

The [disposable replica set suite](../../scripts/test-mongo.sh) runs
`TestMongoLoad` against two relay instances with independent database clients.
This is a small correctness check. Measure sustained database traffic separately
on isolated infrastructure. Before extrapolating to agents, check admission
sizes with real welcomes, then measure end-to-end delays, control traffic,
re-admission after retention and per-device recovery on the actual clients.
