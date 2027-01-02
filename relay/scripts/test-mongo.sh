#!/usr/bin/env bash
# A private, disposable three-member set. All three mongod processes share
# one container's loopback. The same ports are published on host loopback
# so the driver sees the addresses MongoDB advertises.
set -euo pipefail
cd "$(dirname "$0")/.."
setname="agora-test-$(python3 -c 'import secrets; print(secrets.token_hex(8))')"
read -r a b c < <(python3 - <<'PY'
import socket
sockets = [socket.socket() for _ in range(3)]
for s in sockets:
    s.bind(("127.0.0.1", 0))
print(*(s.getsockname()[1] for s in sockets))
PY
)
container=$(docker run --rm -d --user mongodb --ulimit nofile=65536:65536 \
  --tmpfs /data/db:rw,size=2g,mode=1777 --tmpfs /data/configdb:rw,size=64m,mode=1777 \
  -p "127.0.0.1:$a:$a" -p "127.0.0.1:$b:$b" -p "127.0.0.1:$c:$c" \
  --entrypoint bash mongo:8.0@sha256:409c6c0c62512e19f2b24460e17d5114ed147d555ef4b782d72c902cb816c81c -ec '
    for port in "$2" "$3" "$4"; do
      mkdir "/data/db/$port"
      mongod --replSet "$1" --port "$port" --bind_ip_all --oplogSize 50 \
        --wiredTigerCacheSizeGB 0.25 --dbpath "/data/db/$port" >/dev/null 2>&1 &
    done
    wait -n
  ' bash "$setname" "$a" "$b" "$c")
trap 'docker stop --time 2 "$container" >/dev/null' EXIT
evaluate() {
  docker exec "$container" mongosh --quiet --norc --port "$a" --eval "$1" >/dev/null 2>&1
}
await_mongo() {
  for _ in {1..60}; do
    if evaluate "$1"; then return; fi
    sleep 1
  done
  echo "Replica set did not reach the expected state" >&2
  exit 1
}
await_mongo 'quit(db.adminCommand({ping: 1}).ok ? 0 : 1)'
await_mongo "quit(rs.initiate({_id:'$setname',members:[
  {_id:0,host:'127.0.0.1:$a'}, {_id:1,host:'127.0.0.1:$b'}, {_id:2,host:'127.0.0.1:$c'}
]}).ok || db.hello().setName === '$setname' ? 0 : 1)"
await_mongo 'const members=rs.status().members
  quit(members.filter(m=>m.state===1).length===1 && members.filter(m=>m.state===2).length===2 ? 0 : 1)'
echo "Disposable replica set ready (one primary and two secondaries)"
export AGORA_TEST_MONGO_URI="mongodb://127.0.0.1:$a,127.0.0.1:$b,127.0.0.1:$c/?replicaSet=$setname"
export AGORA_TEST_MONGO_REPLICA_SET="$setname"
export AGORA_TEST_MONGO_FAILOVER=1
# Complete the shared store suite before changing the primary. Keep all
# raw driver output private, reporting only test names and verdicts.
go test -p 1 -race -count=1 -timeout 10m -json -run '^Test(Mongo|ReplicaFailover)' . ./mongostore |
  python3 -c '
import json, sys
required = {"TestMongoStore", "TestMongoIndexes", "TestMongoLastResortAfterACrash",
            "TestMongoRestoreKeepsNothing", "TestMongoCompatibility", "TestMongoHostTransaction",
            "TestMongoLoad", "TestReplicaFailover"}
suite = set()
skipped = False
for line in sys.stdin:
    e = json.loads(line)
    name = e.get("Test", "")
    if name and e["Action"] in ("pass", "fail", "skip"):
        if "/" not in name or e["Action"] != "pass":
            print(e["Action"], name, flush=True)
        if e["Action"] == "skip":
            skipped = True
        if e["Action"] == "pass":
            required.discard(name)
            if name.startswith("TestMongoStore/") and name.count("/") == 1:
                suite.add(name)
print("Shared store cases passed:", len(suite))
if skipped or len(suite) < 31:
    sys.exit("Incomplete MongoDB store run")
if required:
    sys.exit("Missing passing test(s): " + ", ".join(sorted(required)))'
