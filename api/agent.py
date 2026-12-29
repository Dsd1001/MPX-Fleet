"""The agent (mpx-fleet) against a panel, with the exit running.
Usage: agent.py <fixture.json>, the one of conformance.py. "fleet" is the program."""
import json, os, queue, shlex, socket, subprocess, sys, tempfile, threading, time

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
def admin(action): subprocess.run(shlex.split(f["admin"]) + [action], check=True, stdout=subprocess.DEVNULL)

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
        self.p = subprocess.Popen([f["fleet"], "agent", "--state", dir, "--platform", "linux", *more], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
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
login = {"panel": f["url"], "account": f["account"], "password": f["password"]}
a = Agent(work + "/a", "--name", "First")
try:
    r = a.do("login", **{**login, "password": "wrong"}); ok("wrong password", r["error"]["code"] == "login_failed", r)
    r = a.do("login", **login); ok("login", r["ok"], r)
    ok("connect", a.do("connect")["ok"])
    ok("data flows", until(lambda: flows(mine["port"])))
    ok("shown as connected", until(lambda: a.state["tunnels"][0]["state"] == "connected" and a.state["tunnels"][0]["entries"][0]["received"] >= 5), a.state)
    r = a.do("port", tunnel=a.state["tunnels"][0]["id"], route=a.state["tunnels"][0]["entries"][0]["route"], port=mine["port"] + 100)
    ok("own port", r["ok"] and until(lambda: flows(mine["port"] + 100)), r)
    a.do("port", tunnel=a.state["tunnels"][0]["id"], route=a.state["tunnels"][0]["entries"][0]["route"], port=0)
    ok("the port of the panel again", until(lambda: flows(mine["port"])))
    b = Agent(work + "/b", "--name", "Second"); ok("a second device", b.do("login", **login)["ok"])
    mode = lambda p: os.stat(p).st_mode & 0o777
    ok("the account is private", mode(work + "/a/state.json") == 0o600)
    r = a.do("devices")["data"]["devices"]; ok("device list", {d["name"] for d in r} >= {"First", "Second"}, r)
    ok("second device resets the link", b.do("reset_link")["ok"])
    ok("the first one gets the new key by itself", until(lambda: flows(mine["port"]) and any("密钥" in x for x in a.log), 40), a.log)
    r = a.do("remove_device", device=next(d["id"] for d in r if d["name"] == "Second")); ok("remove it", r["ok"], r)
    b.do("refresh"); ok("it is signed out", until(lambda: b.state["signed_in"] == "" and b.state["problem"]), b.state); ok("and ends with its client", b.close() == 0)
    ok("the first one goes on", until(lambda: flows(mine["port"]), 40), a.log)
    link = a.do("my_link")["data"]["url"]
    c = Agent(work + "/c"); r = c.do("link", link=link); ok("personal link", r["ok"] and c.do("state")["data"]["signed_in"] == "link", r); c.close()
    admin("disable"); a.do("refresh"); ok("disabled account", until(lambda: a.state["notice"] and a.state["tunnels"] == []), a.state)
    try: open_ = flows(mine["port"])
    except OSError: open_ = False
    ok("its ports are closed", not open_)
    admin("enable"); a.do("refresh"); ok("enabled again", until(lambda: flows(mine["port"]), 40), a.log)
    admin("move"); a.do("refresh"); ok("another group", until(lambda: flows(other["port"]), 40), a.state)
    admin("back"); a.do("refresh"); ok("and back", until(lambda: flows(mine["port"]), 40), a.state)
    a.close(); a = Agent(work + "/a", "--name", "First")
    ok("connected again after a restart", until(lambda: flows(mine["port"])), a.log)
    secret = link.rsplit("/", 1)[1]; ok("no secret in the log", secret not in "\n".join(a.log))
    ok("logout", a.do("logout")["ok"] and until(lambda: a.state["signed_in"] == ""))
    print(f"\n{passed} checks passed")
finally:
    exit.terminate(); a.p.kill()
