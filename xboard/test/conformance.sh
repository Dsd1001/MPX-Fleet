#!/usr/bin/env bash
# Runs the tests of the plugin against a fresh Xboard with SQLite:
#   conformance.sh <xboard directory>
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd) panel=$(cd "$1" && pwd)
work=$(mktemp -d); trap 'kill ${server:-} 2>/dev/null || true; pkill -P ${server:-0} 2>/dev/null || true; rm -rf "$work"' EXIT
target=${MPX_TARGET:-$here/../target/conformance}
build() { (cd "$here/.." && CARGO_TARGET_DIR=$target cargo build -q "$@"); }
build --example ask && cp "$target/debug/examples/ask" "$work/mpx-ask"
read -r seed public < <("$work/mpx-ask" key) # a client key only for this test
halves=$(MPX_CLIENT_KEY=$seed "$work/mpx-ask" halves)
export ${halves?}
build --bins --example ask
cp "$target"/debug/{mpx-exit,mpx-client,mpx-fleet} "$work/" && cp "$target/debug/examples/ask" "$work/mpx-ask"
export MPX_CLIENT_PUBLIC_KEY=$public
port=$((20000 + RANDOM % 9000)) base=
base=http://127.0.0.1:$port
"$here/test/setup.sh" "$panel" "$base"
"$here/test/serve.sh" "$panel" "$port" > "$work/server.log" 2>&1 & server=$!
for _ in $(seq 50); do curl -s -o /dev/null "$base/s/x" && break; sleep .2; done
cat > "$work/admin.py" <<'P'
import json, subprocess, sys, urllib.request
work, base, panel, action = sys.argv[1:5]
def call(path, data=None, token=""):
    r = urllib.request.Request(base + path, None if data is None else json.dumps(data).encode(), {"Content-Type": "application/json", "Accept": "application/json", "Authorization": token})
    return json.load(urllib.request.urlopen(r))["data"]
def sign_in(name): return call("/api/v1/passport/auth/login", {"email": name + "@example.com", "password": "test-password"})["auth_data"]
def links():
    """The one of Xboard, in both forms it has."""
    own = call("/api/v1/user/getSubscribe", token=sign_in("one"))["subscribe_url"]
    return [own, f"{base}/api/v1/client/subscribe?token={own.rsplit('/', 1)[1]}&flag=clash"]
if action == "setup":
    p = int(base.rsplit(":", 1)[1])
    token = sign_in("admin")
    A = lambda path, data=None: call("/api/v2/testadmin/mpx/" + path, data, token)
    A("tunnel/save", {"name": "T", "port": p + 1, "enabled": True, "scheduler_mode": "auto", "group_1": True, "group_2": True})
    A("relay/save", {"name": "R", "host": "127.0.0.1", "port": p + 1, "enabled": True, "tunnel": "1"})
    for i, name in enumerate(["mine", "other"]):
        A("landing/save", {"node": str(i + 1), "name": name, "address": f"127.0.0.1:{p + 4 + i}", "listen_port": p + 2 + i, "enabled": True, "tunnel": "1"})
    json.dump({"url": base, "subscriptions": links(), "group": "普通", "device_limit": 3, "sync": A("tunnel/fetch")[0]["token"], "relay": f"127.0.0.1:{p + 1}",
        "landings": {"mine": {"name": "mine", "port": p + 2, "target": f"127.0.0.1:{p + 4}"}, "other": {"name": "other", "port": p + 3, "target": f"127.0.0.1:{p + 5}"}},
        "admin": f"python3 {work}/admin.py {work} {base} {panel}", "counts": False, "exit": work + "/mpx-exit", "client": work + "/mpx-client", "fleet": work + "/mpx-fleet", "ask": work + "/mpx-ask", "ordinary": True}, open(work + "/fixture.json", "w"))
elif action == "forget":
    token = sign_in("admin")
    call("/api/v2/testadmin/mpx/device/drop", {"id": call("/api/v2/testadmin/mpx/device/fetch?search=one%40", token=token)[-1]["id"]}, token)
elif action == "reset":
    call("/api/v1/user/resetSecurity", token=sign_in("one"))
    print(json.dumps(links()))
else:
    change = {"disable": "'banned' => 1", "enable": "'banned' => 0", "move": "'group_id' => 2", "back": "'group_id' => 1"}[action]
    subprocess.run(["php", "-r", 'require "vendor/autoload.php"; $a = require "bootstrap/app.php"; $a->make(Illuminate\\Contracts\\Console\\Kernel::class)->bootstrap(); App\\Models\\User::where("id", 2)->update([' + change + ']);'], cwd=panel, check=True)
P
python3 "$work/admin.py" "$work" "$base" "$panel" setup
python3 -u "$here/../api/conformance.py" "$work/fixture.json" || { tail -20 "$panel/storage/logs/laravel.log"; exit 1; }
python3 -u "$here/../api/agent.py" "$work/fixture.json"
kill $server; pkill -P $server 2>/dev/null || true
"$here/test/setup.sh" "$panel" "$base" > /dev/null
"$here/test/serve.sh" "$panel" "$port" > "$work/server.log" 2>&1 & server=$!
sleep 2
python3 "$here/test/admin_test.py" "$base" "$panel" "$work/mpx-ask" || { tail -20 "$panel/storage/logs/laravel.log" | cut -c1-600; exit 1; }
