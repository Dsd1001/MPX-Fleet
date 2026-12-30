"""Exercises the admin pages of the plugin on a fresh test panel.
Usage: admin_test.py <panel address> <xboard directory> <mpx-ask>"""
import json, sqlite3, time, subprocess, sys, urllib.error, urllib.request

base, root, program = sys.argv[1:4]

def http(method, url, body=None, auth=None):
    h = {'Accept': 'application/json', 'Content-Type': 'application/json'}
    if auth: h['Authorization'] = auth
    r = urllib.request.Request(url, None if body is None else json.dumps(body).encode(), h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=20) as f: return f.status, json.load(f)
    except urllib.error.HTTPError as e:
        t = e.read()
        try: return e.code, json.loads(t)
        except ValueError: return e.code, t.decode(errors='replace')[:300]

def ok(what): print('ok:', what, flush=True)
def php(code):
    subprocess.run(['php', '-r', f'''require "vendor/autoload.php"; $a = require "bootstrap/app.php"; $a->make(Illuminate\\Contracts\\Console\\Kernel::class)->bootstrap(); {code}'''], cwd=root, check=True)
def login(mail):
    s, j = http('POST', base + '/api/v1/passport/auth/login', {'email': mail, 'password': 'test-password'})
    assert s == 200, j
    return j['data']['auth_data']
def app(auth):
    s, j = http('GET', base + '/api/v1/user/getSubscribe', auth=auth)
    assert s == 200, j
    return j['data']

def ask(*args, text=None):
    r = subprocess.run([program, *args], input=text, text=True, capture_output=True)
    return json.loads(r.stdout) if r.returncode == 0 else r.stderr
def device(auth, n=1): return ask('sub', app(auth)['subscribe_url'], f'{n:02x}' * 32)

admin, one, two = login('admin@example.com'), login('one@example.com'), login('two@example.com')
A = base + '/api/v2/testadmin/mpx'
def rows(page, q=''):
    s, j = http('GET', f'{A}/{page}/fetch?current=1&pageSize=20{q}', auth=admin); assert s == 200, j
    return j['data']
def saved(page, **f):
    s, j = http('POST', f'{A}/{page}/save', f, admin); assert s == 200, j
def drop(page, id):
    s, j = http('POST', f'{A}/{page}/drop', {'id': id}, admin); assert s == 200, j
state = lambda page, name: {r['name']: r for r in rows(page)}[name]['state']
def exit(revision='', boot='', users=()):
    j = ask('sync', {r['name']: r for r in rows('tunnel')}['T1']['token'], text=json.dumps({'time': int(time.time()), 'version': '1.0.0', 'boot': boot, 'revision': revision, 'users': list(users)}))
    assert 'revision' in j, j
    return j
names = lambda auth: [[e['name'] for e in t['landings']['entries']] for t in device(auth)['tunnels']]

for page in ('tunnel', 'relay', 'landing', 'user', 'device', 'online'):
    for auth in (None, one):
        s, j = http('GET', f'{A}/{page}/fetch', auth=auth); assert s in (401, 403), (page, s, j)
ok('the admin pages are closed to others')
assert 'mpx' not in app(one) and device(one)['tunnels'] == [] and app(one)['subscribe_url']
ok('without tunnels an account works as before')

saved('relay', name='early', enabled=True, host='192.0.2.1', port=24001)
assert '还没有隧道' in state('relay', 'early')
saved('tunnel', name='', port=80, enabled=True)
r = rows('tunnel')[0]; assert all(w in r['state'] for w in ('还没生效', '名称：没填', '出口端口：要在', '可用用户组')), r
drop('tunnel', r['id'])
saved('tunnel', name='T1', port=8849, enabled=True, scheduler_mode='auto', group_1=True, group_2=True)
saved('tunnel', name='T2', port=8850, enabled=True, scheduler_mode='weighted', group_1=False, group_2=True)
t = {r['name']: r for r in rows('tunnel')}
assert '没选所属隧道' in state('relay', 'early') and '没有可用的中转机' in t['T1']['state']
t1, t2 = str(t['T1']['id']), str(t['T2']['id'])
s, j = http('GET', base + '/api/v2/testadmin/plugin/getPlugins', auth=admin); assert s == 200, j
f = {k: v['form'] for k, v in next(p for p in j['data'] if p['code'] == 'mpx_fleet')['admin_crud'].items()}
assert [(k, v['label']) for k, v in f['tunnels'].items() if v['type'] == 'boolean'] == [('enabled', '启用'), ('group_1', '可用用户组：普通'), ('group_2', '可用用户组：VIP')], f['tunnels']
assert [o['value'] for o in f['landings']['node']['options']] == ['1', '2', '3'] and [o['label'] for o in f['relays']['tunnel']['options']] == ['T1', 'T2'], f
ok('the forms offer the groups, nodes and tunnels of the panel')

saved('relay', **{**rows('relay')[0], 'tunnel': t1}); assert state('relay', 'early') == '已启用'
for name, want, change in (('b1', '没填 IP', dict(host='')), ('b2', 'IP 不对', dict(host='nonsense')), ('b3', '没填端口', dict(port=0)), ('b4', '1-65535', dict(port=70000)), ('b5', '没填下行', dict(tunnel=t2)), ('b6', '重复', dict(host='192.0.2.1', port=24001)), ('b7', '已停用', dict(enabled=False))):
    saved('relay', **{**dict(name=name, enabled=True, host='192.0.2.50', port=1, tunnel=t1), **change}); assert want in state('relay', name), (name, state('relay', name))
    drop('relay', {r['name']: r for r in rows('relay')}[name]['id'])
saved('relay', name='fast', enabled=True, host='192.0.2.2', port=24002, download_mbps=200.5, upload_mbps=0, tunnel=t2)
ok('each mistake in a relay is named')

saved('landing', node='0', address='nohost', enabled=True, listen_port=80, name='', tunnel='9')
r = rows('landing')[0]; assert all(w in r['state'] for w in ('还没生效', '对应节点：没选', '真实地址：要像', '本地端口：要在', '走哪条隧道：这条隧道已经不在了')) and r['address'] == 'nohost', r
saved('landing', id=r['id'], node='1', address='a.example.com:8443', enabled=True, tunnel=t1, name='', listen_port=0)
saved('landing', node='2', address='198.51.100.2:443', enabled=True, tunnel=t1, name='B', listen_port=0)
saved('landing', node='3', address='198.51.100.3:443', enabled=True, tunnel=t2, name='C', listen_port=0)
assert names(one) == [['Node A']] and names(two) == [['B'], ['C']], (names(one), names(two))
good = {r['name']: r for r in rows('landing')}['B']
saved('landing', **{**good, 'address': 'nohost', 'listen_port': 11001})
r = {r['name']: r for r in rows('landing')}['B']; assert '仍用原来的' in r['state'] and '已被落地“Node A”使用' in r['state'], r
assert names(two) == [['B'], ['C']]
saved('landing', **good); assert {r['name']: r for r in rows('landing')}['B'] == good
for page in ('tunnel', 'landing', 'relay'):
    x = rows(page)[0]; saved(page, **x); assert x in rows(page), page
ok('a form with mistakes is kept, says what is wrong, and changes nothing in use')

d = device(two); key = d['tunnels'][0]['tunnel']['transport_key']
assert d['tunnels'][1]['tunnel']['relays'] == [{'host': '192.0.2.2', 'port': 24002, 'download_mbps': 200.5}] and key != d['tunnels'][1]['tunnel']['transport_key']
x = exit('', 'boot', [{'id': '3', 'devices': 2, 'connections': 7, 'up': 1, 'down': 1}])
o = rows('online'); assert [(r['email'], r['devices'], r['tunnel']) for r in o] == [('two@example.com', 2, 'T1')], o
assert {r['name']: r for r in rows('tunnel')}['T1']['exit'] == '正常 1.0.0'
u = rows('user', '&search=two%40')[0]; assert u['online'] == 2 and u['registered'] == '1 / 3' and u['state'] == '可用' and 'api_key' not in u, u
assert [u['key'] for u in x['users'] if u['id'] == '3'] == [key]
s, j = http('POST', A + '/user/save', {'id': 3, 'devices': 0, 'reset': True}, admin); assert s == 200, j
assert '0 / 3' == rows('user', '&search=two%40')[0]['registered'] and device(two)['tunnels'][0]['tunnel']['transport_key'] != key and key not in json.dumps(exit())
ok('the admin sees who is connected, and can reset a user')

key = device(two)['tunnels'][0]['tunnel']['transport_key']; device(two, 2), device(two, 3)
assert device(two, 4)['error']['code'] == 'devices' and rows('user', '&search=two%40')[0]['registered'] == '3 / 3'
r = rows('device', '&search=two%40'); assert len(r) == 3 and r[0]['platform'] == 'Linux test' and r[0]['email'] == 'two@example.com', r
drop('device', [x for x in r if x['id'] == max(y['id'] for y in r)][0]['id'])
assert 'tunnels' in device(two, 4) and device(two, 3)['error']['code'] == 'devices' and device(two)['tunnels'][0]['tunnel']['transport_key'] != key
php("Illuminate\\Support\\Facades\\DB::table('mpx_devices')->where('user_id', 3)->update(['seen_at' => time() - 31 * 86400]);")
assert rows('device', '&search=two%40') == [] and 'tunnels' in device(two, 5) and len(rows('device', '&search=two%40')) == 1
saved('user', id=3, devices=1, reset=False); assert device(two, 6)['error']['code'] == 'devices'; saved('user', id=3, devices=0, reset=True)
ok('devices are counted, removed and forgotten')

key = device(two)['tunnels'][0]['tunnel']['transport_key']
own = app(two)['subscribe_url']
def changed(sql, status, back):
    php(f"App\\Models\\User::where('id', 3)->update({sql});")
    s = ask('sub', own, '01' * 32)['account']['status']
    assert s == status and '3' not in {u['id'] for u in exit()['users']}, (s, status)
    php(f"App\\Models\\User::where('id', 3)->update({back});")
changed("['expired_at' => 5]", 'expired', "['expired_at' => time() + 86400]")
changed("['u' => 100 << 30]", 'traffic', "['u' => 0]")
changed("['banned' => 1]", 'disabled', "['banned' => 0]")
two = login('two@example.com')
s, j = http('GET', base + '/api/v1/user/resetSecurity', auth=two); assert s == 200, j
assert device(two)['tunnels'][0]['tunnel']['transport_key'] != key
ok('expiry, traffic, bans and a reset subscription take effect at once')

s, j = http('POST', A + '/tunnel/drop', {'id': t1}, admin); assert s == 422 and '还有落地' in j['message'], j
php("App\\Models\\Server::where('id', 2)->delete();")
assert '不在了' in state('landing', 'B') and names(two) == [['C']]
ok('removing leaves no landing open to more than before')

log = '\n'.join(str(r) for r in sqlite3.connect(root + '/test.sqlite').execute('select * from v2_admin_audit_log')); assert '/mpx/tunnel/save' in log
for x in (t['T1']['token'].rsplit('#', 1)[1], key): assert x not in log
ok('the audit log holds no addresses or keys')

php("Illuminate\\Support\\Facades\\DB::statement('alter table mpx_tunnels rename to broken');")
d = app(two); assert d['subscribe_url'] and device(two)['error']['code'] == 'internal'; login('two@example.com')
php("Illuminate\\Support\\Facades\\DB::statement('alter table broken rename to mpx_tunnels');")
ok('with the plugin broken, accounts still work')
own = app(two)['subscribe_url']; before = device(two)
def nodes(agent):
    with urllib.request.urlopen(urllib.request.Request(own, headers={'User-Agent': agent})) as r: return r.read()
agents = 'Surge iOS/3000', 'clash.meta', 'Mozilla/5.0'
on = [nodes(a) for a in agents]
php("$m = app(App\\Services\\Plugin\\PluginManager::class); $m->disable('mpx_fleet');")
assert [nodes(a) for a in agents] == on and 'plain HTTP 200' in device(two)
ok('other apps get the very same with and without the plugin')
php("$m = app(App\\Services\\Plugin\\PluginManager::class); $c = App\\Models\\Plugin::where('code', 'mpx_fleet')->value('config'); $m->uninstall('mpx_fleet'); $m->install('mpx_fleet'); $m->enable('mpx_fleet'); App\\Models\\Plugin::where('code', 'mpx_fleet')->first()->update(['config' => $c]);")
assert device(two) == before
ok('off and on again, and installed again, keys and devices stay')
