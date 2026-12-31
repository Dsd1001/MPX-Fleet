#!/usr/bin/env bash
# Runs api/conformance.py against MPX Provision.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d); trap 'kill ${server:-} 2>/dev/null || true; rm -rf "$work"' EXIT
target=${MPX_TARGET:-$PWD/target/conformance}
build() { CARGO_TARGET_DIR=$target cargo build -q "$@"; }
build --example ask && cp "$target/debug/examples/ask" "$work/mpx-ask"
read -r seed public < <("$work/mpx-ask" key) # a client key only for this test
halves=$(MPX_CLIENT_KEY=$seed "$work/mpx-ask" halves)
export ${halves?}
build --bins --example ask && build -p mpx-provision
cp "$target"/debug/{mpx-exit,mpx-client,mpx-fleet} "$work/" && cp "$target/debug/examples/ask" "$work/mpx-ask"
cp "${MPX_PROVISION:-$target/debug/mpx-provision}" "$work/mpx-provision"
export MPX_CLIENT_PUBLIC_KEY=$public
"$work/mpx-provision" admin --data "$work/data" root > "$work/admin"
port=$((20000 + RANDOM % 9000))
"$work/mpx-provision" serve --data "$work/data" --listen "127.0.0.1:$port" & server=$!
cat > "$work/admin.py" <<'P'
import json, socket, sys, time, urllib.request
work, base, action = sys.argv[1:4]
def call(path, data=None, token=""):
    r = urllib.request.Request(base + path, None if data is None else json.dumps(data).encode(), {"Content-Type": "application/json", "Authorization": "Bearer " + token})
    return json.load(urllib.request.urlopen(r))
for _ in range(50):
    try: call("/healthz")
    except ValueError: break
    except OSError: time.sleep(.1)
# A request without a path once ended the whole panel.
for line in ("CONNECT x:1", "OPTIONS *", "GET http://x"):
    with socket.create_connection(("127.0.0.1", int(base.rsplit(":", 1)[1])), 5) as s:
        s.sendall(f"{line} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n".encode())
        assert s.recv(99), line
name, password = [l.split("=")[1].strip() for l in open(work + "/admin")]
token = call("/api/portal/login", {"account": name, "password": password})["token"]
A = lambda path, data=None: call("/api/admin/" + path, data, token)
find = lambda: [u["id"] for u in A("users?q=alice")["items"]][0]
alice = {"name": "alice", "group_id": 1, "device_limit": 3, "admin": False, "disabled": False, "traffic_limit": 0, "expires_at": 0, "note": ""}
if action == "setup":
    p = int(base.rsplit(":", 1)[1])
    A("groups/save", {"name": "另一组"})
    A("tunnels/save", {"name": "T", "port": p + 1, "max_sessions": 64, "scheduler": "auto", "enabled": True})
    A("relays/save", {"tunnel_id": 1, "name": "R", "host": "127.0.0.1", "port": p + 1, "enabled": True})
    for i, (n, g) in enumerate([("mine", 1), ("other", 2)]):
        A("landings/save", {"tunnel_id": 1, "name": n, "address": f"127.0.0.1:{p + 4 + i}", "local_port": p + 2 + i, "enabled": True, "groups": [g]})
    A("users/save", {**alice, "password": "correct horse"})
    json.dump({"url": base, "subscriptions": [A(f"users/{find()}/detail")["subscription"]], "group": "默认组", "device_limit": 3, "sync": A("tunnels")[0]["sync"], "relay": f"127.0.0.1:{p + 1}",
        "landings": {"mine": {"name": "mine", "port": p + 2, "target": f"127.0.0.1:{p + 4}"}, "other": {"name": "other", "port": p + 3, "target": f"127.0.0.1:{p + 5}"}},
        "admin": f"python3 {work}/admin.py {work} {base}", "counts": True, "exit": work + "/mpx-exit", "client": work + "/mpx-client", "fleet": work + "/mpx-fleet", "ask": work + "/mpx-ask", "ordinary": False}, open(work + "/fixture.json", "w"))
elif action == "forget":
    u = find(); A("users/device-remove", {"user": u, "id": A(f"users/{u}/detail")["devices"][-1]["id"]})
elif action == "reset":
    print(json.dumps([A("users/reset-link", {"id": find()})["subscription"]]))
else:
    alice["id"] = find()
    A("users/save", {**alice, "disabled": action == "disable", "group_id": 2 if action == "move" else 1})
P
python3 "$work/admin.py" "$work" "http://127.0.0.1:$port" setup
python3 -u api/conformance.py "$work/fixture.json"
python3 -u api/agent.py "$work/fixture.json"
