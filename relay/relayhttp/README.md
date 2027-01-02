# HTTP adapter for the Agora relay

`github.com/iterion-cloud/agora/relay/relayhttp` serves the 14 routes in
[agora.relay/0](../../docs/relay.md). The host supplies the listener,
identity service, store, limits and request accounting. Sign-in and device
enrolment stay in the host.

## Mount the routes

Dispatch the relay prefix before the host's `http.ServeMux`. Otherwise the
mux can redirect paths such as `/api/agora` and `/api/agora//versions`
before the relay can return a structured refusal. Here `server` is the
host's `*http.Server` and `mux` handles its other routes.

```go
const base = "/api/agora"
h, err := relayhttp.New(relayhttp.Config{
    Enabled: true, BasePath: base,
    Store: store, People: people, Limits: limits,
    Authenticate: authenticate, Admit: admit, Allow: allow,
    Draining: draining,
})
if err != nil {
    return err
}
server.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
    if r.URL.Path == base || strings.HasPrefix(r.URL.Path, base+"/") {
        h.ServeHTTP(w, r)
        return
    }
    mux.ServeHTTP(w, r)
})
```

The client uses the base address ending in `/api/agora`. For example, it
discovers versions at `GET /api/agora/versions`. For a dedicated server
use an empty base path and set `server.Handler = h` directly.
When disabled, the handler exposes no routes and
answers 404. An enabled host can still refuse a disabled organisation.

`h.Routes()` returns a fresh inventory including each method, complete
pattern, query parameters, request and response types, statuses, error
descriptions and maximum body size in bytes. Use it for OpenAPI and any
outer request limiter. Append and publish allow extra space for base64.
The handler also bounds chunked uploads.

## Static placement by organisation

Use `relayhttp.NewPartitioned(cfg, map[string]relay.Store{"a": east, "b": west})`
with `cfg.Store` unset to keep each organisation on one partition. The
constructor copies the map. All front ends must install the same assignments.
Only the caller verified after upload selects a partition. Unknown assignments
return 503. Recheck the assignment before retrying. Never switch to a new
empty store to keep serving. The ordinary `New` constructor stays unchanged.

Keep directory, logs, quotas, deduplication records, packages and access changes
together. Run retention and compaction once per backing store. This layout
does not coordinate live moves. Before changing an assignment, drain and stop
every old writer and outstanding wait, transfer the complete consistent store,
verify membership, heads, reservations and retry receipts, then enable only
the new generation. Keep the route closed on an uncertain handoff. A failed
partition must not move an organisation to another store automatically.
This map does not provide cross-operator access. See the
[separate experimental profile](../../docs/federation.md).

## Host hooks

Supply concurrency-safe hooks that honour the request context.

- `Authenticate` verifies the device token without the Bearer scheme.
  Return its organisation, account, device and membership ID. The handler
  checks membership and refreshes the administrator role via `People`.
- `Admit` checks device, account and organisation status after the upload
  and again after a successful wait. Use `ErrTokenRefused` for an invalid
  credential and `ErrNotEnabled` for a disabled organisation. Unexpected
  errors produce a generic 500 response.
- `Allow` charges a request using the supplied per-minute limit. A package
  take also charges the requesting device and the target device in the
  caller's organisation. Return zero to admit or a positive delay for a
  429 response with `Retry-After`.
- Close `Draining` before shutting down the listener. Pending waits finish
  and new waits receive `draining`. Allow enough time for the configured
  wait in the HTTP server and reverse proxy.

## Test interoperability

Run `go test -race ./relayhttp` from the Go module for the route inventory,
refusals, quotas, revoked devices, interrupted uploads and wait lifecycle.
From the repository root, with Go 1.26, Devbox and jq, run

```sh
devbox run -- bash relay/scripts/test-http.sh
```

This builds the repository's Rust conformance checker and a Rust client
test. Each runs against a fresh loopback server. The checker exercises
organisation boundaries and a disabled organisation. The real client
receives a relay address, device token and temporary test trust anchor.
It creates a log, sends a note over HTTPS and reads the entry back.

The script requires both tests to run and pass. Fixture tokens stay in
private temporary files. Child program output is checked in memory and
kept out of CI logs. The existing Rust doubles remain available for
deterministic failure tests.
