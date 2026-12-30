#!/usr/bin/env bash
# Uses the real install scripts on a throwaway machine with systemd, as root:
#   install.sh <folder with the files of build-linux.sh>
# Everything runs on this machine: the panel, the exit, the client, a landing.
set -euo pipefail
dir=$(cd "$1" && pwd); here=$(cd "$(dirname "$0")" && pwd); arch=amd64; [[ $(uname -m) == x86_64 ]] || arch=arm64
ok() { echo "ok   $*"; }
fail() { echo "FAILED $*"; journalctl -u mpx-exit -u mpx-provision -u mpx-fleet -n 40 --no-pager; exit 1; }
until_ok() { local what=$1; shift; for _ in $(seq 60); do "$@" >/dev/null 2>&1 && { ok "$what"; return; }; sleep 0.5; done; fail "$what"; }
work=$(mktemp -d); trap 'kill $(jobs -p) 2>/dev/null || true; umount "$work/noexec" 2>/dev/null || true; rm -rf "$work"' EXIT; cd "$work"
exit_=(bash "$dir/install-exit.sh") panel=(bash "$dir/install-provision.sh")

for s in exit provision; do bash "$dir/install-$s.sh" help | grep -q install || fail "help of $s"; done
"${exit_[@]}" install --sync http://127.0.0.1:18080/api/v1/sync/0123456789abcdef#0123456789abcdef0123456789abcdef > out 2>&1 && fail "an address that does not answer"
[[ ! -e /etc/mpx-exit && ! -e /usr/local/bin/mpx-exit && ! -e /usr/local/bin/mpx-exit.new ]] || fail "left something behind"; ok "an exit without a panel is not installed"

"${panel[@]}" install --port 18080 > out || fail "$(cat out)"; ok "panel installed"
password=$(sed -n 's/.*管理员密码：\([^[:cntrl:]]*\).*/\1/p' out)
cat > api.py <<'P'
import json, sys, urllib.request
base, token, path, *data = sys.argv[1:]
r = urllib.request.Request(base + path, data[0].encode() if data else None, {"Content-Type": "application/json", "Authorization": "Bearer " + token})
print(urllib.request.urlopen(r).read().decode())
P
base=http://127.0.0.1:18080
call() { python3 api.py $base "$token" "$@"; }
sign_in() { token=; token=$(call /api/portal/login "{\"account\":\"admin\",\"password\":\"$1\"}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])'); }
sign_in "$password"; ok "the shown password works"
call /api/admin/tunnels/save '{"name":"T","port":18849,"max_sessions":64,"scheduler":"auto","enabled":true}' > /dev/null
call /api/admin/relays/save '{"tunnel_id":1,"name":"R","host":"127.0.0.1","port":18849,"enabled":true}' > /dev/null
call /api/admin/landings/save '{"tunnel_id":1,"name":"web","address":"127.0.0.1:18000","local_port":21001,"enabled":true,"groups":[1]}' > /dev/null
call /api/admin/users/save '{"name":"alice","password":"correct horse","group_id":1,"device_limit":3}' > /dev/null
sync=$(call /api/admin/tunnels | python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["sync"])')
# Some servers let nothing run from the folder for temporary files.
mkdir noexec; mount -t tmpfs -o noexec tmpfs noexec
TMPDIR=$work/noexec "${exit_[@]}" install --sync "$sync" > out || fail "$(cat out)"; grep -q 18849 out || fail "the port is not shown"; ok "exit installed"
grep -q "${sync##*#}" out && fail "the sync address is printed"
[[ $(stat -c %a /etc/mpx-exit/config.json) == 600 && $(ps -o user= -C mpx-exit) != root ]] || fail "rights"; ok "the exit is not root, its address is private"

mkdir site; head -c 3000000 /dev/urandom > site/file; (cd site && python3 -m http.server 18000 --bind 127.0.0.1 > /dev/null 2>&1) &
client=$dir/mpx-fleet-linux-$arch
subscription=$(call "/api/admin/users/2/detail" | python3 -c 'import json,sys; print(json.load(sys.stdin)["subscription"])')
echo "$subscription" | "$client" install > out || fail "$(cat out)"
grep -q '127.0.0.1:21001' out || fail "$(cat out)"; ok "client installed and subscribed"
[[ $(ps -o user= -C mpx-fleet) != root ]] || fail "the client is root"
grep -rqa "transport_key\|$(basename "$subscription")" /var/lib/mpx-fleet /var/lib/private/mpx-fleet /var/lib/mpx-exit /var/lib/private/mpx-exit 2>/dev/null && fail "readable on the disk"; ok "nothing readable on the disk"
[[ $(curl -s -o /dev/null -w "%{http_code}" "$subscription") == 404 ]] || fail "the link answers a browser"; ok "a browser finds nothing at the link"
curl -fsS --max-time 20 -o got http://127.0.0.1:21001/file && cmp got site/file || fail "the file"; ok "a file through the tunnel"
mpx-fleet port web 1080 > /dev/null; until_ok "another local port" curl -fsS --max-time 5 -o /dev/null http://127.0.0.1:1080/file
systemctl restart mpx-exit mpx-fleet; until_ok "all of it after a restart" curl -fsS --max-time 5 -o /dev/null http://127.0.0.1:1080/file
until_ok "the exit shows its devices" bash -c "bash '$dir/install-exit.sh' info | grep -q '在线设备：1 台'"

systemctl stop mpx-provision; systemctl restart mpx-exit; until_ok "the exit starts without the panel" curl -fsS --max-time 5 -o /dev/null http://127.0.0.1:1080/file
systemctl start mpx-provision; until_ok "the panel is back" curl -fsS -o /dev/null $base/
"${panel[@]}" backup "$work/copy.db" > /dev/null; call /api/admin/users/save '{"name":"later","password":"correct horse","group_id":1}' > /dev/null
"${panel[@]}" restore "$work/copy.db" --yes > /dev/null; call '/api/admin/users?q=later' | grep -q '"total":0' || fail "restore"; ok "backup and restore"
"${panel[@]}" password admin > out; sign_in "$(sed -n 's/.*新密码：\([^[:cntrl:]]*\).*/\1/p' out)"; ok "another admin password"

# Another way to reach the panel, by command and by hand.
python3 -m http.server 18082 --bind 127.0.0.1 > /dev/null 2>&1 & until_ok "a port in use" bash -c '(exec 3<>/dev/tcp/127.0.0.1/18082)'
"${panel[@]}" access --port 18082 --yes > out 2>&1 && fail "took a port in use"; until_ok "the panel stays where it was" curl -fsS -o /dev/null $base/
"${panel[@]}" access --port 18080 --yes | grep -q '没有改动' || fail "the same port"
"${panel[@]}" access --proxy 18080 --yes > out || fail "$(cat out)"; ss -Hltn 'sport = :18080' | grep -q 127.0.0.1 || fail "still open to others"
"${panel[@]}" access --proxy 18083 --yes > out || fail "$(cat out)"; curl -fsS -o /dev/null http://127.0.0.1:18083/ || fail "the new port"
curl -s -o /dev/null $base/ && fail "the old port still answers"; ok "another port"
sed -i 's/127.0.0.1:18083 --trust-proxy/0.0.0.0:18080/' /etc/mpx-provision.conf; systemctl restart mpx-provision; until_ok "the settings changed by hand" curl -fsS -o /dev/null $base/
/usr/local/bin/mpx-exit check < /etc/mpx-exit/config.json | grep -q '^listen=18849' || fail "check"; ok "the exit checks its file"

# An update: the installed programs become different files first.
for p in exit provision; do cp /usr/local/bin/mpx-$p x; printf ' ' >> x; systemctl stop mpx-$p; cp x /usr/local/bin/mpx-$p; systemctl start mpx-$p; done
"${exit_[@]}" apply-update > out || fail "$(cat out)"; "${panel[@]}" apply-update >> out || fail "$(cat out)"
cmp "$dir/mpx-exit-linux-$arch" /usr/local/bin/mpx-exit; cmp "$dir/mpx-provision-linux-$arch" /usr/local/bin/mpx-provision; ok "updated"
"$client" install > out; until_ok "still working" curl -fsS --max-time 5 -o /dev/null http://127.0.0.1:1080/file
# And one that does not start.
sha=$(sed -n "s/^SHA256_$arch=//p" "$dir/install-exit.sh"); mkdir bad; printf '#!/bin/sh\nexit 1\n' > bad/mpx-exit-linux-$arch
sed "s/$sha/$(sha256sum bad/mpx-exit-linux-$arch | cut -d' ' -f1)/" "$dir/install-exit.sh" > bad/install-exit.sh
bash bad/install-exit.sh apply-update > out 2>&1 && fail "a broken update was accepted"; until_ok "a broken update is taken back" curl -fsS --max-time 5 -o /dev/null http://127.0.0.1:1080/file

mpx-fleet uninstall > /dev/null; "${exit_[@]}" uninstall --yes > /dev/null; "${panel[@]}" uninstall --yes > /dev/null
"${panel[@]}" install --proxy 18081 > out; grep -q '找到上次保留的数据' out || fail "$(cat out)"; grep -q 管理员密码 out && fail "another admin"
ss -Hltn 'sport = :18081' | grep -q 127.0.0.1 || fail "not only on this machine"; ok "the data is kept for installing again"
"${panel[@]}" uninstall --yes --purge > /dev/null
for f in /usr/local/bin/mpx-{exit,provision,fleet} /etc/mpx-exit /etc/mpx-provision.conf{,.previous} /var/lib/mpx-{provision,exit,fleet} /var/lib/private/mpx-{exit,fleet} /etc/systemd/system/mpx-{exit,provision,fleet}.service; do [[ ! -e $f ]] || fail "$f is left"; done
ok "nothing is left"
