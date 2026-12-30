"""The agent (mpx-fleet) against a panel, with the exit running.
Usage: agent.py <fixture.json>, the one of conformance.py. "fleet" is the program."""
import json, os, queue, re, shlex, socket, subprocess, sys, tempfile, threading, time

f = json.load(open(sys.argv[1]))
mine, other = f["landings"]["mine"], f["landings"]["other"]
passed = 0
def ok(what, right=True, detail=""):
    global passed
    if not right: sys.exit(f"FAILED {what} {detail}")
    passed += 1; print("ok  ", what)
def until(check, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if check(): return True
        except (OSError, KeyError, IndexError): pass
        time.sleep(.1)
    return False
def admin(action): return subprocess.run(shlex.split(f["admin"]) + [action], check=True, stdout=subprocess.PIPE, text=True).stdout

def echo(target):
    host, port = target.rsplit(":", 1)
    l = socket.create_server((host, int(port)))
    def one(c):
        with c:
            while d := c.recv(65536): c.sendall(d)
    def loop():
        while True:
            c, _ = l.accept(); threading.Thread(target=one, args=(c,), daemon=True).start()
    threading.Thread(target=loop, daemon=True).start()
def flows(port):
    with socket.create_connection(("127.0.0.1", port), 3) as c:
        c.settimeout(3); c.sendall(b"hello"); return c.recv(5) == b"hello"

class Agent:
    def __init__(self, dir, *more):
        self.p = subprocess.Popen([f["fleet"], "agent", "--state", dir, "--platform", "linux", *more], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env={**os.environ, "MPX_STORE_KEY": "ab" * 32})
        self.state, self.log, self.replies, self.n, self.raw = {}, [], queue.Queue(), 0, ""
        threading.Thread(target=self.read, daemon=True).start()
    def read(self):
        for line in self.p.stdout:
            j = json.loads(line)
            if "state" in j: self.state = j["state"]
            elif "log" in j: self.log.append(j["log"]["text"])
            else: self.replies.put(j)
    def do(self, do, **more):
        self.n += 1
        self.p.stdin.write(json.dumps({"id": self.n, "do": do, **more}) + "\n"); self.p.stdin.flush()
        r = self.replies.get(timeout=60); assert r["id"] == self.n, r
        return r
    def close(self): self.p.stdin.close(); return self.p.wait(10)

for x in (mine, other): echo(x["target"])
work = tempfile.mkdtemp()
exit = subprocess.Popen([f["exit"], "run"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, env={**os.environ, "STATE_DIRECTORY": work + "/e"})
os.mkdir(work + "/e"); exit.stdin.write(json.dumps({"sync": f["sync"]}).encode()); exit.stdin.close()
links = f["subscriptions"] = json.loads(admin("reset"))
a = Agent(work + "/a")
try:
    for bad in ("", f["url"], f["url"] + "/s/" + "0" * 48): r = a.do("subscribe", link=bad); ok("not a subscription", r["error"]["code"] == "invalid", r)
    r = a.do("connect"); ok("nothing to connect yet", r["error"]["code"] == "invalid", r)
    r = a.do("subscribe", link=links[0]); ok("subscribe", r["ok"] and a.do("state")["data"]["subscribed"], r)
    ok("connect", a.do("connect")["ok"])
    ok("data flows", until(lambda: flows(mine["port"])))
    ok("shown as connected", until(lambda: a.state["tunnels"][0]["state"] == "connected" and a.state["tunnels"][0]["entries"][0]["received"] >= 5), a.state)
    r = a.do("port", tunnel=a.state["tunnels"][0]["id"], route=a.state["tunnels"][0]["entries"][0]["route"], port=mine["port"] + 100)
    ok("own port", r["ok"] and until(lambda: flows(mine["port"] + 100)), r)
    a.do("port", tunnel=a.state["tunnels"][0]["id"], route=a.state["tunnels"][0]["entries"][0]["route"], port=0)
    ok("the port of the panel again", until(lambda: flows(mine["port"])))
    mode = lambda p: os.stat(p).st_mode & 0o777
    ok("the subscription is private", mode(work + "/a/state.bin") == 0o600)
    kept = b"".join(open(work + "/a/" + n, "rb").read() for n in os.listdir(work + "/a"))
    ok("and not readable", not any(x.encode() in kept for x in ("transport_key", "relays", links[0].rsplit("/", 1)[1], mine["name"])))
    seen = json.dumps(a.state)
    for n, link in enumerate(links):
        b = Agent(work + f"/b{n}"); r = b.do("subscribe", link=" " + link + "\n"); s = b.do("state")["data"]
        ok(f"link {n + 1} on another device", r["ok"] and s["name"] and [t["id"] for t in s["tunnels"]] == [t["id"] for t in a.state["tunnels"]], r)
        b.do("unsubscribe"); ok("ends with its client", b.close() == 0)
    more = [Agent(work + f"/m{n}") for n in range(f["device_limit"])]
    answers = [m.do("subscribe", link=links[0]) for m in more]
    ok("one device too many is told so", [r["ok"] for r in answers] == [True] * (f["device_limit"] - 1) + [False] and answers[-1]["error"]["code"] == "devices", answers)
    more[0].do("unsubscribe"); ok("another one gives its place", more[-1].do("subscribe", link=links[0])["ok"])
    for m in more: m.do("unsubscribe"); m.close()
    ok("no address of a relay is shown", f["relay"].split(":")[1] not in json.dumps(a.state) + "".join(a.log), a.log)
    links = json.loads(admin("reset")); ok("a reset ends the old link by itself", until(lambda: not a.state["subscribed"] and a.state["problem"], 40), a.state)
    ok("the new link", a.do("subscribe", link=links[-1])["ok"] and a.do("connect")["ok"] and until(lambda: flows(mine["port"]), 40), a.log)
    admin("disable"); a.do("refresh"); ok("disabled account", until(lambda: a.state["notice"] and a.state["tunnels"] == []), a.state)
    try: open_ = flows(mine["port"])
    except OSError: open_ = False
    ok("its ports are closed", not open_)
    admin("enable"); a.do("refresh"); ok("enabled again", until(lambda: flows(mine["port"]), 40), a.log)
    admin("move"); a.do("refresh"); ok("another group", until(lambda: flows(other["port"]), 40), a.state)
    admin("back"); a.do("refresh"); ok("and back", until(lambda: flows(mine["port"]), 40), a.state)
    a.close(); a = Agent(work + "/a")
    ok("connected again after a restart", until(lambda: flows(mine["port"])), a.log)
    ok("no link in the log or the state", not any(re.search("[0-9A-Za-z]{32,}", l)[0] in "\n".join(a.log) + seen + json.dumps(a.state) for l in links + f["subscriptions"]))
    ok("unsubscribe", a.do("unsubscribe")["ok"] and until(lambda: not a.state["subscribed"]))
    print(f"\n{passed} checks passed")
finally:
    exit.terminate(); a.p.kill()
