#!/usr/bin/env python3
"""Checks a panel against api/README.md, together with the real exit and engine.

    conformance.py fixture.json

The fixture describes a panel made only for this test:
  url          address of the panel
  account, password, group, device_limit (2 or more)
  sync         sync address of its only tunnel
  landings     {"mine": {"name", "port", "target"}, "other": {...}}: one the account may
               use and one of another group; the targets are ports on this machine
  relay        127.0.0.1:<port the exit listens on>
  admin        command that changes the account: <admin> disable|enable|move|back
  counts       whether the panel counts the traffic the exit reports
  exit, client paths of mpx-exit and mpx-client
"""
import json, os, re, shlex, socket, subprocess, sys, tempfile, threading, time, urllib.error, urllib.request, uuid

F = json.load(open(sys.argv[1]))
BASE = F["url"] + "/api/v1/mpx"
HEX = re.compile(r"^[0-9a-f]{64}$")
done = 0


def call(path, data=None, token=None, method=None):
    url = path if path.startswith("http") else BASE + path
    headers = {"Accept": "application/json"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = "Bearer " + token
    r = urllib.request.Request(url, None if data is None else json.dumps(data).encode(), headers, method=method or ("GET" if data is None else "POST"))
    try:
        with urllib.request.urlopen(r, timeout=20) as a:
            return a.status, json.load(a)
    except urllib.error.HTTPError as e:
        text = e.read().decode(errors="replace")
        try:
            return e.code, json.loads(text)
        except ValueError:
            raise SystemExit(f"{path}: HTTP {e.code}, not JSON: {text[:300]}")


def ok(what, condition, detail=""):
    global done
    if not condition:
        raise SystemExit(f"FAILED: {what} {detail}")
    done += 1
    print("ok  ", what)


def refused(what, answer, status, code):
    ok(what, answer[0] == status and answer[1].get("error", {}).get("code") == code and answer[1]["error"].get("message"), answer)


def device(n):
    return {"id": f"conformance-{n}-{uuid.uuid4().hex[:8]}", "name": f"Test {n}", "platform": "linux", "version": "1.0.0"}


def login(d=None, password=None):
    return call("/login", {"account": F["account"], "password": password or F["password"], **({"device": d} if d else {})})


def admin(action):
    subprocess.run(shlex.split(F["admin"]) + [action], check=True)


def sync(revision="", boot="", users=()):
    return call(F["sync"], {"version": "test", "boot": boot, "revision": revision, "users": list(users)})


def config(token):
    s, c = call("/config", token=token)
    assert s == 200, (s, c)
    return c


# Service information
s, info = call("/info")
ok("info", s == 200 and info["api"] == 1 and info["name"] and info["edition"] in ("provision", "xboard") and {"login", "link", "devices"} <= set(info["features"]), info)

# Signing in
refused("wrong password", login(device(0), "wrong-password"), 401, "login_failed")
refused("bad device id", login({**device(0), "id": "x"}), 400, "invalid")
refused("config without a token", call("/config"), 401, "unauthorized")
refused("config with a wrong token", call("/config", token="0" * 64), 401, "unauthorized")
first = device(1)
s, a = login(first)
ok("login", s == 200 and a["token"], a)
token = a["token"]

# Configuration
c = config(token)
mine, other = F["landings"]["mine"], F["landings"]["other"]
ok("config", c["api"] == 1 and c["revision"] and c["interval"] > 0)
ok("account", c["account"]["status"] == "active" and c["account"]["device_limit"] == F["device_limit"] and c["account"]["group"] == F["group"]
   and isinstance(c["account"]["expires_at"], int) and isinstance(c["account"]["traffic"]["used"], int) and isinstance(c["account"]["traffic"]["limit"], int), c["account"])
t = c["tunnels"][0]
host, port = F["relay"].split(":")
ok("tunnel", len(c["tunnels"]) == 1 and t["schema_version"] == 4 and t["kind"] == "tunnel" and isinstance(t["id"], str) and HEX.match(t["tunnel"]["transport_key"])
   and t["tunnel"]["relays"] == [{"host": host, "port": int(port)}], t)
ok("only permitted landings", [(e["name"], e["listen_port"]) for e in t["landings"]["entries"]] == [(mine["name"], mine["port"])], t["landings"])
ok("no address of a landing", mine["target"] not in json.dumps(c) and other["name"] not in json.dumps(c))
check = subprocess.run([F["client"], "validate"], input=json.dumps(t), text=True, capture_output=True)
ok("engine accepts it unchanged", check.returncode == 0, check.stdout)
ok("revision is stable", config(token)["revision"] == c["revision"])

# Devices
limit = F["device_limit"]
tokens = [login(device(n))[1]["token"] for n in range(2, limit + 1)]
refused("device limit", login(device(99)), 409, "device_limit")
s, again = login(first)
ok("same device again", s == 200)
refused("its old token has ended", call("/config", token=token), 401, "unauthorized")
token = again["token"]
s, web = login()
ok("web session does not count", s == 200)
s, d = call("/devices", token=token)
ok("device list", s == 200 and d["limit"] == limit and len(d["devices"]) == limit and [x["name"] for x in d["devices"] if x["current"]] == ["Test 1"]
   and all({"id", "name", "platform", "version", "last_seen"} <= set(x) for x in d["devices"]), d)
gone = [x for x in d["devices"] if x["name"] == "Test 2"][0]
before = config(token)["tunnels"][0]["tunnel"]["transport_key"]
s, _ = call("/devices/remove", {"id": gone["id"]}, token)
ok("remove a device", s == 200)
refused("removed device", call("/config", token=tokens[0]), 401, "unauthorized")
refused("remove it again", call("/devices/remove", {"id": gone["id"]}, token), 404, "not_found")
after = config(token)
ok("its key ends as well", after["tunnels"][0]["tunnel"]["transport_key"] != before and after["revision"] != c["revision"])

# Personal link
s, l = call("/link", token=token)
ok("link", s == 200 and l["url"].startswith("http"))
s, by_link = call(l["url"])
ok("link gives the same", s == 200 and by_link["tunnels"] == config(token)["tunnels"] and by_link["revision"] == after["revision"])
s, l2 = call("/link/reset", {}, token)
ok("reset link", s == 200 and l2["url"] != l["url"])
refused("old link", call(l["url"]), 404, "not_found")
ok("new key after a reset", call(l2["url"])[1]["tunnels"][0]["tunnel"]["transport_key"] != after["tunnels"][0]["tunnel"]["transport_key"])

# Exit
refused("unknown exit", call(F["sync"][:-6] + "000000", {"version": "test", "boot": "", "revision": "", "users": []}), 404, "not_found")
s, x = sync()
key = config(token)["tunnels"][0]["tunnel"]["transport_key"]
me = [u for u in x["users"] if u["key"] == key]
ok("exit document", s == 200 and x["api"] == 1 and x["listen"] == int(port) and x["revision"] and {r["tcp"] for r in x["routes"]} == {mine["target"], other["target"]}, x)
ok("exit knows the key", len(me) == 1 and me[0]["devices"] == limit and isinstance(me[0]["id"], str))
ok("exit has the same permissions", x["access"][me[0]["access"]]["routes"] == [t["landings"]["entries"][0]["route"]])
s, u = sync(x["revision"])
ok("unchanged", s == 200 and u["unchanged"] is True and u["revision"] == x["revision"] and "users" not in u)
if F["counts"]:
    used = lambda: config(token)["account"]["traffic"]["used"]
    report = lambda boot, up, down: sync(x["revision"], boot, [{"id": me[0]["id"], "devices": 1, "connections": 1, "up": up, "down": down}])
    start = used()
    report("boot-1", 100, 1000); report("boot-1", 100, 1000); report("boot-1", 150, 1500)
    ok("traffic is counted once", used() - start == 1650, used() - start)
    report("boot-2", 10, 20)
    ok("an exit that restarted", used() - start == 1680)
s, _ = sync("", "boot-9", [{"id": "999999", "devices": 1, "connections": 1, "up": 5, "down": 5}, {"id": "x", "devices": 1, "connections": 0, "up": 1, "down": 1}])
ok("unknown users do no harm", s == 200)

# The real thing
state = tempfile.mkdtemp()


def echo(target, prefix):
    l = socket.create_server(("127.0.0.1", int(target.split(":")[1])))
    def one(c):
        with c:
            c.sendall(prefix)
            while data := c.recv(65536):
                c.sendall(data)
    def loop():
        while True:
            c, _ = l.accept()
            threading.Thread(target=one, args=(c,), daemon=True).start()
    threading.Thread(target=loop, daemon=True).start()


def reach(text=b"hello", limit=20):
    end = time.time() + limit
    while time.time() < end:
        try:
            with socket.create_connection(("127.0.0.1", mine["port"]), 3) as c:
                c.settimeout(12)
                c.sendall(text)
                got = b""
                while len(got) < len(text) + 5:
                    part = c.recv(65536)
                    if not part:
                        break
                    got += part
                if got == b"mine:" + text:
                    return True
        except OSError:
            pass
        time.sleep(0.3)
    return False


echo(mine["target"], b"mine:"); echo(other["target"], b"other")
exit_log, client_log = open(state + "/exit.log", "w+"), open(state + "/client.log", "w+")
exit_ = subprocess.Popen([F["exit"], "run"], stdin=subprocess.PIPE, stdout=exit_log, stderr=exit_log, text=True, env={**os.environ, "STATE_DIRECTORY": state})
exit_.stdin.write(json.dumps({"sync": F["sync"]})); exit_.stdin.close()
engine = subprocess.Popen([F["client"], "run"], stdin=subprocess.PIPE, stdout=client_log, stderr=client_log, text=True)
give = lambda: (engine.stdin.write(json.dumps(config(token)["tunnels"][0]) + "\n"), engine.stdin.flush())
try:
    give()
    ok("data flows through exit and engine", reach(), open(state + "/exit.log").read() + open(state + "/client.log").read()[-1500:])
    if F["counts"]:
        start = config(token)["account"]["traffic"]["used"]
        ok("a megabyte", reach(b"x" * 1000000))
        for _ in range(60):
            moved = config(token)["account"]["traffic"]["used"] - start
            if moved >= 2000000:
                break
            time.sleep(0.5)
        ok("and it is counted", 2000000 <= moved < 2001000, moved)
    call("/link/reset", {}, token)
    time.sleep(11)
    ok("the exit refuses the old key", not reach(limit=2) and '"reason":"key"' in open(state + "/client.log").read())
    give()
    ok("the new key works", reach())
    admin("disable")
    c = config(token)
    ok("disabled account", c["account"]["status"] == "disabled" and c["tunnels"] == [], c)
    refused("disabled account cannot sign in", login(device(1)), 403, "account_disabled")
    ok("exit does not know it any more", all(u["id"] != me[0]["id"] for u in sync()[1]["users"]))
    time.sleep(11)
    ok("and has ended it", not reach(limit=2))
    admin("enable")
    ok("enabled again", config(token)["account"]["status"] == "active")
    ok("comes back by itself", reach(limit=30))
    admin("move")
    ok("another group", [e["name"] for e in config(token)["tunnels"][0]["landings"]["entries"]] == [other["name"]])
    time.sleep(11)
    ok("the old landing is closed", not reach(limit=2))
    admin("back")
finally:
    engine.terminate(); exit_.terminate(); engine.wait(); exit_.wait()
text = open(state + "/exit.log").read()
ok("no secret in the log of the exit", "/exit/" not in text and key not in text)

s, _ = call("/logout", {}, token)
ok("logout", s == 200)
refused("after logout", call("/config", token=token), 401, "unauthorized")
print(f"\n{done} checks passed")
