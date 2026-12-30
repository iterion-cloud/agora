#!/usr/bin/env bash
# Build the two Rust consumers from this checkout. Only executable paths
# cross into the Go test harness. It creates private, per-test fixtures.
set -euo pipefail
cd "$(dirname "$0")/../.."
checker=$(cargo build --locked -p agora-conformance --bin agora-conformance --message-format=json-render-diagnostics |
  jq -er 'select(.reason == "compiler-artifact" and .target.name == "agora-conformance" and .executable != null) | .executable')
client=$(cargo test --locked -p agora-transport --test go_relay --no-run --message-format=json-render-diagnostics |
  jq -er 'select(.reason == "compiler-artifact" and .target.name == "go_relay" and .executable != null) | .executable')
test -x "$checker" && test -x "$client" || exit 1
export AGORA_TEST_CONFORMANCE="$checker" AGORA_TEST_CLIENT="$client"
cd relay
go test -count=1 -json -run '^TestRust(Conformance|Client)$' ./relayhttp |
  jq -ers '
    [.[] | select(.Action == "pass" and .Test != null) | .Test] as $passed |
    if ($passed | sort) == ["TestRustClient", "TestRustConformance"] and all(.[]; .Action != "skip")
    then $passed[] | "pass " + .
    else error("Incomplete Rust interoperability run")
    end'
