# Checking a relay

`agora-conformance` asks a running server for everything that [`agora.relay/0`](relay.md)
promises, from outside, and says which promises it keeps. Any server can be checked: it only
needs an address and a few accounts.

```sh
cargo run -p agora-conformance -- relay.json
```

```json
{
  "address": "http://127.0.0.1:8080/api/agora",
  "tokens": {
    "administrator": "iag_…",
    "first": "iag_…",
    "first_again": "iag_…",
    "second": "iag_…",
    "third": "iag_…",
    "outsider": "iag_…",
    "off": "iag_…"
  }
}
```

| Token | Of |
|---|---|
| `administrator` | An administrator of the organisation |
| `first`, `first_again` | Two devices of one ordinary account of this organisation |
| `second`, `third` | Two other ordinary accounts of this organisation |
| `outsider` | An administrator of another organisation |
| `off` | Someone of an organisation where Agora is off. May be absent |

- **Give it organisations made for this run**, never one that people use. It creates logs,
  writes to the directory and publishes key packages, and nothing removes them.
- **Its devices are new at each run.** A device that already published a key package cannot
  show what happens when none is left.
- It speaks HTTP without TLS, so it runs beside the relay.
- The report never shows a token, even one that the relay repeats in an answer.
- It ends with 0 when every check passes, 1 when one fails, 2 when it could not start.

A run takes as long as the longest wait of the relay, and a few seconds more: most checks
run at the same time. The last two run alone, because the others would disturb them.

A relay stays free where its page leaves it free. One that answers `rate_exceeded` is asked again
after its `Retry-After`, and neither that time nor the one it took to refuse is held against it.
One that is slow to say what it did is not at fault either, and a wait is timed from when a
reader could see it done.

**The clock is the one of the program**, and it also counts the network. So a wait is timed until
two measures show the same, and one pause makes no fault. When the relay kept the reader waiting
too, a measure shows nothing. After five of them the check fails with `not measured`: nobody
could tell, which is not to say that the relay is late.

A server that lags behind the one that took an entry is asked again for a second. Pages may be of
any size within the contract, and lists in any order. A quiet wait lasts `wait_seconds`.
After a visible change, the check allows the greater of two seconds and half of
`wait_seconds`. A reader sent to a server that lags can miss a delay of up to a second.

The checker exercises a wait naming 256 logs, a changed number in either direction
and removal during a wait. The body checks reject 257 logs in one request. A device
can issue successive waits for different sets. These checks measure neither its
time to revisit every log nor the capacity of a deployment.

## What it cannot see

- An entry emptied after its retention, and what a retry gets then.
- What a retry gets on another server after a lost reply.
- A list or wait failing as a whole when one backing store cannot answer.
- The ceilings on rate, on volume and on the waits of a device.
- What happens to a wait when the server stops.
- An accepted entry lost when the server is killed.
- A token of another kind, expired or revoked.
- What becomes of the places of an account that leaves the organisation and comes back.
- A body that never comes whole.

The relay proves these with tests of its own. The Go suite in `relay/suite_test.go`
forces lost replies across two relay instances, then closes the log, empties the entry
and removes access. It also checks a shared volume limit and a device with one open
wait and a log outside that wait. It injects a failure while reading the ends of
several logs.

## The relay in memory

`agora_conformance::reference` is a relay that follows the page and nothing more. The checks
pass against it, and `scripts/mutants.py` breaks it one rule at a time: each time, the check
that names the rule fails. A client can be tried against it without a server. It keeps
nothing, empties nothing, and caps neither rate nor volume.
