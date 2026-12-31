import {h, session, call, client, act, toast, copy, dialog, confirmed, bytes, day, time, platforms, deviceTable, signIn} from './app.js';

const root = document.getElementById('root'), GB = 1024 ** 3;
const RELEASE = 'https://github.com/Dsd1001/mpx-fleet/releases/latest/download/install-exit.sh';
const api = (path, data) => call('/api/admin/' + path, data);
const schedulers = {auto: '自动（推荐）', aggregate: '合并带宽', protect: '优先稳定', weighted: '按带宽分配'};
let page = 'overview', info = {name: 'MPX'};
const pages = {overview: ['概览', overview], tunnels: ['隧道', tunnels], relays: ['中转机', relays], landings: ['落地', landings], groups: ['权限组', groups], users: ['用户', users], invites: ['邀请码', invites], downloads: ['客户端下载', downloads], settings: ['系统设置', settings], logs: ['操作记录', logs]};

session.ended = () => login();

function login() {
  signIn(root, info.name + ' 管理后台', async r => {
    if (r.admin) return show();
    await client('logout', {}).catch(() => {}); session.token = null;
    throw new Error('这个账号不是管理员');
  });
}

async function show(to) {
  if (to) page = to;
  const main = h('main', {}, h('div', {class: 'empty'}, '正在加载…'));
  root.replaceChildren(h('div', {class: 'shell'}, h('aside', {class: 'side'}, h('b', {}, info.name), Object.entries(pages).map(([id, [text]]) => h('button', {class: page === id && 'on', onclick: () => show(id)}, text)),
    h('button', {onclick: async () => { await client('logout', {}).catch(() => {}); session.token = null; login(); }}, '退出登录')), main));
  try { main.replaceChildren(...[await pages[page][1]()].flat().filter(Boolean)); }
  catch (e) { main.replaceChildren(h('div', {class: 'empty badtext'}, e.message)); }
}

// fields: [key, label, kind, extra]. Kinds: text password number bool select checks date gb
function form(title, fields, value, save, note) {
  const inputs = {}, error = h('p', {class: 'error', role: 'alert'});
  const rows = fields.filter(Boolean).map(([key, label, kind, extra = {}]) => {
    const v = value[key];
    let input, read;
    if (kind === 'bool') {
      input = h('input', {type: 'checkbox', checked: !!v}); inputs[key] = () => input.checked;
      return h('div', {}, h('label', {class: 'check', style: 'margin-bottom:14px'}, input, label));
    }
    if (kind === 'checks') {
      const boxes = extra.options.map(([id, text]) => { const b = h('input', {type: 'checkbox', checked: (v || []).includes(id)}); return [id, b, h('label', {class: 'check'}, b, text)]; });
      inputs[key] = () => boxes.filter(b => b[1].checked).map(b => b[0]);
      return h('div', {class: 'field', style: 'margin-bottom:14px'}, h('b', {}, label), h('div', {}, boxes.map(b => b[2])), extra.hint && h('small', {}, extra.hint));
    }
    if (kind === 'select') {
      input = h('select', {}, extra.options.map(([id, text]) => h('option', {value: id}, text)));
      input.value = v ?? extra.options[0]?.[0]; const number = typeof extra.options[0]?.[0] === 'number';
      read = () => number ? Number(input.value) : input.value;
    } else if (kind === 'number') { input = h('input', {type: 'number', step: 'any', value: v ?? 0}); read = () => Number(input.value); }
    else if (kind === 'gb') { input = h('input', {type: 'number', step: 'any', min: 0, value: +((v || 0) / GB).toFixed(3)}); read = () => Math.round(Number(input.value) * GB); }
    else if (kind === 'date') {
      const d = v ? new Date(v * 1000) : null;
      input = h('input', {type: 'date', value: d ? `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, 0)}-${String(d.getDate()).padStart(2, 0)}` : ''});
      read = () => input.value ? Math.floor(new Date(input.value + 'T23:59:59').getTime() / 1000) : 0;
    } else { input = h('input', {type: kind === 'password' ? 'password' : 'text', autocomplete: kind === 'password' ? 'new-password' : 'off', placeholder: extra.placeholder, value: v ?? ''}); read = () => input.value; }
    inputs[key] = read;
    return h('label', {class: 'field'}, h('span', {}, label), input, extra.hint && h('small', {}, extra.hint));
  });
  const button = h('button', {class: 'main'}, '保存');
  const d = dialog(title, h('form', {onsubmit: async e => {
    e.preventDefault(); error.textContent = ''; button.disabled = true;
    const out = {...(value.id ? {id: value.id} : {})};
    for (const k in inputs) out[k] = inputs[k]();
    try { const r = await save(out); d.close(); r === false || (toast('已保存'), show()); }
    catch (x) { error.textContent = x.message; button.disabled = false; }
  }}, note && h('p', {class: 'soft', style: 'margin-top:0'}, note), rows, error, button));
}

const head = (title, ...buttons) => h('div', {class: 'head'}, h('h1', {}, title), h('div', {class: 'row'}, buttons));
const plus = (text, f) => h('button', {class: 'main', onclick: act(f)}, text);
const table = (columns, rows, empty) => h('div', {class: 'card scroll'}, rows.length ? h('table', {}, h('tr', {}, columns.map(c => h('th', {}, c))), rows.map(r => h('tr', {}, r.map((c, i) => h('td', {class: i === r.length - 1 && columns[i] === '' && 'act'}, c))))) : h('div', {class: 'empty'}, empty));
const edit = f => h('button', {class: 'link', onclick: act(f)}, '编辑');
const drop = (path, item, name, warning) => h('button', {class: 'link bad', onclick: act(async () => { if (await confirmed('删除「' + name + '」', warning, '删除')) { await api(path + '/delete', {id: item.id}); toast('已删除'); show(); } })}, '删除');
const state = (ok, yes, no) => h('span', {class: ok ? 'tag good' : 'tag bad'}, ok ? yes : no);
const off = i => !i.enabled && h('span', {class: 'tag'}, '停用');
const need = (items, what, to) => { if (!items.length) { show(to); throw new Error('请先添加' + what); } return items; };

async function overview() {
  const o = await api('overview'), most = Math.max(1, ...o.days.map(d => d.up + d.down));
  const tile = (n, t) => h('div', {class: 'tile'}, h('strong', {}, n), h('span', {class: 'soft'}, t));
  return [head('概览'), h('div', {class: 'tiles'}, tile(`${o.online_exits} / ${o.tunnels}`, '出口在线'), tile(o.online_users, '在线用户'), tile(o.online_devices, '在线设备'), tile(bytes(o.today), '今天的流量'), tile(o.users, '用户'), tile(o.landings, '落地')),
    !o.tunnels && h('div', {class: 'card'}, h('h2', {}, '第一次使用'), h('ol', {}, ['在「隧道」里新建一条隧道，把给出的安装命令复制到出口服务器上运行。', '在「中转机」里填写每台中转机的 IP 和端口，中转机上把这个端口转发到出口。', '在「落地」里填写要访问的地址，并选择哪些权限组可以用。', '在「用户」里新建用户，让他在客户端填写面板地址、账号和密码。'].map(t => h('li', {}, t)))),
    h('div', {class: 'card'}, h('h2', {}, '最近 30 天的流量'), o.days.length ? h('div', {class: 'bars'}, o.days.map(d => h('i', {title: `${d.day}  上传 ${bytes(d.up)}  下载 ${bytes(d.down)}`, style: `height:${(d.up + d.down) / most * 100}%`}))) : h('div', {class: 'empty'}, '还没有流量')),
    o.top.length > 0 && table(['今天用得最多', '流量'], o.top.map(t => [t.name, bytes(t.used)]), '')];
}

function installing(t) {
  const command = `curl -fsSLo install-exit.sh ${RELEASE} && bash install-exit.sh install --sync '${t.sync}'`;
  dialog(t.name + '：安装出口', h('p', {style: 'margin-top:0'}, '用 SSH 登录出口服务器（Debian 11 / Ubuntu 20.04 以上），粘贴运行：'), h('code', {class: 'code'}, command), h('button', {class: 'main', onclick: () => copy(command)}, '复制命令'),
    h('p', {}, '也可以只复制同步地址，在脚本菜单里粘贴：'), h('code', {class: 'code'}, t.sync), h('button', {onclick: () => copy(t.sync)}, '复制地址'),
    location.protocol === 'http:' && h('p', {class: 'warn'}, '这个面板没有使用 HTTPS，密钥会明文传输。正式使用前请配置域名。'),
    h('hr', {style: 'border:0;border-top:1px solid var(--line);margin:18px 0'}), h('p', {}, '同步地址泄露时可以重置。重置后要在出口服务器上换成新地址。'), h('button', {class: 'bad', onclick: act(async () => { if (await confirmed('重置同步地址', '出口会马上停止同步，直到换成新地址。', '重置')) { await api('tunnels/reset', {id: t.id}); document.querySelector('dialog')?.close(); toast('已重置'); show(); } })}, '重置同步地址'));
}

async function tunnels() {
  const items = await api('tunnels');
  const open = t => form(t.id ? '编辑隧道' : '新建隧道', [['name', '名称', 'text'], ['port', '出口端口', 'number', {hint: '出口服务器监听的端口，中转机要转发到它。修改后要同时改中转机的转发。'}], ['scheduler', '调度方式', 'select', {options: Object.entries(schedulers), hint: '多条中转线路怎样一起用。「按带宽分配」需要填写每台中转机的带宽。'}],
    ['max_sessions', '最多同时在线的设备', 'number'], ['sort', '排序', 'number', {hint: '小的在前面'}], ['note', '备注', 'text'], ['enabled', '启用', 'bool']], t, v => api('tunnels/save', v));
  return [head('隧道', plus('新建隧道', () => open({port: 8849, max_sessions: 1024, enabled: true}))),
    table(['名称', '出口', '端口', '中转机', '落地', '在线设备', ''], items.map(t => [h('div', {}, h('b', {}, t.name), ' ', off(t), t.note && h('small', {}, t.note)),
      h('div', {}, state(t.online, '在线', t.seen ? '离线' : '未安装'), t.seen && h('small', {}, `${t.exit_address} · ${t.exit_version}${t.online ? '' : ' · ' + time(t.seen)}`), t.problem && h('small', {class: 'badtext'}, t.problem)),
      t.port, t.relays, t.landings, t.online ? t.devices : '—', [h('button', {class: 'link', onclick: () => installing(t)}, '安装出口'), edit(() => open(t)), drop('tunnels', t, t.name, '它的中转机和落地会一起删除，用户会断开。')]]), '还没有隧道')];
}

async function relays() {
  const [items, all] = await Promise.all([api('relays'), api('tunnels')]);
  const open = r => form(r.id ? '编辑中转机' : '添加中转机', [['tunnel_id', '隧道', 'select', {options: need(all, '隧道', 'tunnels').map(t => [t.id, `${t.name}（出口端口 ${t.port}）`])}], ['name', '名称', 'text', {placeholder: '不填就用 IP'}], ['host', 'IPv4 地址', 'text'], ['port', '端口', 'number', {hint: '中转机上接收连接的端口'}],
    ['download_mbps', '下行带宽 Mbps', 'number', {hint: '只有「按带宽分配」会用到，其他方式填 0'}], ['upload_mbps', '上行带宽 Mbps', 'number', {hint: '0 表示自动估算'}], ['sort', '排序', 'number'], ['enabled', '启用', 'bool']], r, v => api('relays/save', v), '中转机不需要安装任何程序，用你习惯的方式把 TCP 端口转发到「出口 IP:出口端口」就可以。');
  return [head('中转机', h('button', {onclick: act(async () => { await api('relays/check', {}); show(); })}, '立即检测'), plus('添加中转机', () => open({port: 8849, enabled: true, tunnel_id: all[0]?.id}))),
    table(['名称', '隧道', '地址', '状态', ''], items.map(r => [h('div', {}, h('b', {}, r.name), ' ', off(r)), r.tunnel_name, h('code', {}, r.host + ':' + r.port),
      !r.enabled ? '—' : r.checked ? h('div', {}, state(r.ok, `可连接 ${r.ms} ms`, '连不上'), h('small', {}, time(r.checked))) : h('span', {class: 'soft'}, '等待检测'), [edit(() => open(r)), drop('relays', r, r.name, '设备会在一分钟内停止使用它。')]]), '还没有中转机'),
    h('p', {class: 'soft'}, '每分钟从面板检测一次端口能否连接。它不代表用户那边的速度和延迟。')];
}

async function landings() {
  const [{items, next_port}, all, sets] = await Promise.all([api('landings'), api('tunnels'), api('groups')]);
  const names = Object.fromEntries(sets.map(g => [g.id, g.name]));
  const open = l => form(l.id ? '编辑落地' : '添加落地', [['tunnel_id', '隧道', 'select', {options: need(all, '隧道', 'tunnels').map(t => [t.id, t.name])}], ['name', '名称', 'text', {hint: '用户看到的名字'}], ['address', '目标地址', 'text', {placeholder: '192.0.2.20:443', hint: '从出口服务器能连到的 IP:端口 或 域名:端口。用户看不到它。'}],
    ['udp', 'UDP 目标地址', 'text', {hint: '和上面一样就不用填'}], ['local_port', '本地端口', 'number', {hint: '在用户设备上是 127.0.0.1 的这个端口，所有落地不能重复'}], ['groups', '哪些权限组可以用', 'checks', {options: sets.map(g => [g.id, g.name])}], ['sort', '排序', 'number'], ['enabled', '启用', 'bool']], l, v => api('landings/save', v));
  return [head('落地', plus('添加落地', () => open({enabled: true, local_port: next_port, tunnel_id: all[0]?.id, groups: sets.length === 1 ? [sets[0].id] : []}))),
    table(['名称', '隧道', '目标地址', '本地端口', '权限组', ''], items.map(l => [h('div', {}, h('b', {}, l.name), ' ', off(l)), l.tunnel_name, h('div', {}, h('code', {}, l.address), l.udp && h('small', {}, 'UDP ', l.udp)), l.local_port,
      l.groups.length ? l.groups.map(g => h('span', {class: 'tag'}, names[g] || g)) : h('span', {class: 'warn'}, '没有人能用'), [edit(() => open(l)), drop('landings', l, l.name, '正在使用它的连接会断开。')]]), '还没有落地')];
}

async function groups() {
  const items = await api('groups');
  const open = g => form(g.id ? '编辑权限组' : '新建权限组', [['name', '名称', 'text'], ['note', '备注', 'text']], g, v => api('groups/save', v));
  return [head('权限组', plus('新建权限组', () => open({}))), table(['名称', '用户', '落地', '备注', ''], items.map(g => [h('b', {}, g.name), g.users, g.landings, g.note, [edit(() => open(g)), drop('groups', g, g.name, `组里的 ${g.users} 个用户会变成没有权限组，暂时不能使用。`)]]), '还没有权限组'),
    h('p', {class: 'soft'}, '每个用户属于一个权限组。权限组能用哪些落地，在「落地」里选择。')];
}

const filter = {q: '', group: '', page: 0};
async function users() {
  const [{items, total}, sets] = await Promise.all([api('users?' + new URLSearchParams(filter)), api('groups')]);
  const options = [[0, '（无，不能使用）'], ...sets.map(g => [g.id, g.name])];
  const limits = [['group_id', '权限组', 'select', {options}], ['expires_at', '到期时间', 'date', {hint: '不填就是永久，当天结束时到期'}], ['traffic_limit', '流量上限 GB', 'gb', {hint: '上传加下载，0 表示不限'}], ['device_limit', '设备数', 'number', {hint: '0 表示不限'}]];
  const fresh = {device_limit: 3, group_id: sets[0]?.id || 0};
  const open = u => form(u.id ? '编辑用户' : '新建用户', [['name', '账号', 'text'], ['password', '密码', 'password', {hint: u.id ? '不修改就留空' : '至少 8 位'}], ...limits, ['note', '备注', 'text'], ['disabled', '停用（马上断开）', 'bool'], ['admin', '管理员（可以登录这个后台）', 'bool']], {...u, group_id: u.group_id || 0, password: ''}, v => api('users/save', v));
  const batch = () => form('批量新建用户', [['name', '账号前缀', 'text', {hint: '会依次加上 001、002、003…'}], ['count', '数量', 'number'], ...limits, ['note', '备注', 'text']], {...fresh, count: 10}, async v => {
    const {items} = await api('users/batch', v), text = items.map(i => i.name + '\t' + i.password).join('\n');
    show(); dialog('已新建 ' + items.length + ' 个用户', h('p', {class: 'warn', style: 'margin-top:0'}, '密码只显示这一次，请现在保存。'), h('code', {class: 'code'}, text), h('button', {class: 'main', onclick: () => copy(text)}, '复制')); return false;
  });
  const more = async u => {
    const d = await api(`users/${u.id}/detail`);
    const again = async text => { document.querySelector('dialog')?.close(); toast(text); await show(); };
    dialog(u.name, h('h2', {}, '订阅链接'), h('p', {class: 'soft', style: 'margin-top:0'}, '发给这个用户，粘贴到 MPX Fleet 客户端里就能用。用别的软件打开看不到任何内容。'),
      h('div', {class: 'row'}, h('button', {onclick: () => copy(d.subscription)}, '复制'), h('button', {class: 'bad', onclick: act(async () => { if (await confirmed('重置订阅链接', '旧链接马上失效，密钥也会更换。用户的每台设备都要换成新的链接。', '重置')) { await api('users/reset-link', {id: u.id}); again('已重置'); } })}, '重置')),
      h('h2', {style: 'margin-top:18px'}, `登记的设备（${d.devices.length}${u.device_limit ? ' / ' + u.device_limit : ''}）`),
      d.devices.length ? deviceTable(d.devices, async x => { await api('users/device-remove', {id: x.id, user: u.id}); again('已移除'); }) : h('p', {class: 'soft'}, '还没有设备使用这条订阅'),
      h('h2', {style: 'margin-top:18px'}, '流量'), h('p', {}, `上传 ${bytes(u.up)}，下载 ${bytes(u.down)} `, h('button', {class: 'link bad', onclick: act(async () => { if (await confirmed('清零流量', '把已用流量改为 0。', '清零')) { await api('users/reset-traffic', {id: u.id}); again('已清零'); } })}, '清零')),
      d.days.length > 0 && h('table', {}, d.days.map(x => h('tr', {}, h('td', {}, x.day), h('td', {}, '↑ ' + bytes(x.up)), h('td', {}, '↓ ' + bytes(x.down))))));
  };
  const search = h('input', {placeholder: '搜索账号或备注', value: filter.q, 'aria-label': '搜索'}), group = h('select', {'aria-label': '权限组', style: 'width:auto'}, h('option', {value: ''}, '全部权限组'), sets.map(g => h('option', {value: g.id}, g.name)));
  group.value = filter.group; group.onchange = () => { filter.group = group.value; filter.page = 0; show(); };
  const now = Date.now() / 1000;
  const status = u => u.disabled ? state(false, '', '停用') : u.expires_at && u.expires_at <= now ? state(false, '', '到期') : u.traffic_limit && u.up + u.down >= u.traffic_limit ? state(false, '', '流量用完') : u.online ? state(true, `在线 ${u.online}`) : h('span', {class: 'tag'}, '离线');
  return [head(`用户（${total}）`, h('button', {onclick: act(batch)}, '批量新建'), plus('新建用户', () => open(fresh))),
    h('form', {class: 'row', style: 'margin-bottom:14px', onsubmit: e => { e.preventDefault(); filter.q = search.value; filter.page = 0; show(); }}, h('div', {class: 'grow'}, search), group, h('button', {}, '搜索')),
    table(['账号', '状态', '权限组', '到期', '流量', '设备数', ''], items.map(u => [h('div', {}, h('b', {}, u.name), ' ', u.admin ? h('span', {class: 'tag'}, '管理员') : null, u.note && h('small', {}, u.note)), status(u), u.group_name || h('span', {class: 'warn'}, '无'), day(u.expires_at),
      bytes(u.up + u.down) + (u.traffic_limit ? ' / ' + bytes(u.traffic_limit) : ''), u.device_limit || '不限', [h('button', {class: 'link', onclick: act(() => more(u))}, '订阅和流量'), edit(() => open(u)), drop('users', u, u.name, '这个用户会马上断开，流量记录也会删除。')]]), '没有用户'),
    total > 50 && h('div', {class: 'row', style: 'justify-content:center'}, h('button', {disabled: filter.page === 0, onclick: () => { filter.page--; show(); }}, '上一页'), `${filter.page + 1} / ${Math.ceil(total / 50)}`, h('button', {disabled: (filter.page + 1) * 50 >= total, onclick: () => { filter.page++; show(); }}, '下一页'))];
}

async function invites() {
  const [items, sets] = await Promise.all([api('invites'), api('groups')]);
  const open = () => form('生成邀请码', [['count', '生成几个', 'number'], ['uses', '每个可以用几次', 'number'], ['group_id', '注册后的权限组', 'select', {options: need(sets, '权限组', 'groups').map(g => [g.id, g.name])}], ['days', '账号有效天数', 'number', {hint: '0 表示永久'}], ['traffic_limit', '流量上限 GB', 'gb', {hint: '0 表示不限'}], ['device_limit', '设备数', 'number', {hint: '0 表示不限'}], ['expires_at', '邀请码到期', 'date', {hint: '不填就一直有效'}], ['note', '备注', 'text']],
    {count: 1, uses: 1, device_limit: 3, group_id: sets[0]?.id}, v => api('invites/save', {...v, traffic: v.traffic_limit, devices: v.device_limit, expires: v.expires_at}));
  return [head('邀请码', plus('生成邀请码', open)), table(['邀请码', '剩余次数', '权限组', '账号有效期', '流量', '设备数', '邀请码到期', '备注', ''], items.map(i => [h('code', {}, i.code), i.uses, i.group_name || '无', i.days ? i.days + ' 天' : '永久', i.traffic_limit ? bytes(i.traffic_limit) : '不限', i.device_limit || '不限', day(i.expires_at), i.note,
    [h('button', {class: 'link', onclick: () => copy(i.code)}, '复制'), drop('invites', i, i.code, '用它注册的用户不受影响。')]]), '没有邀请码。没有邀请码就不能自己注册，只能由你新建用户。')];
}

async function downloads() {
  const items = Object.fromEntries((await client('info')).downloads.map(i => [i.platform, i]));
  const open = p => form(platforms[p] + ' 客户端', [['version', '版本号', 'text', {placeholder: '1.0.0'}], ['url', '下载地址', 'text', {hint: '清空就是取消'}], ['sha256', 'SHA-256', 'text', {hint: '可以不填'}], ['notes', '说明', 'text']], items[p] || {}, v => api('downloads/save', {...v, platform: p}));
  return [head('客户端下载'), table(['系统', '版本', '下载地址', ''], ['windows', 'macos', 'android', 'linux'].map(p => [platforms[p], items[p]?.version || '—', items[p] ? h('code', {}, items[p].url) : h('span', {class: 'soft'}, '没有设置'), [edit(() => open(p))]]), ''),
    h('p', {class: 'soft'}, '这里的地址显示在用户网页上，客户端也会按版本号提醒更新。')];
}

async function settings() {
  const s = await api('settings');
  const open = () => form('系统设置', [['name', '面板名称', 'text'], ['public_url', '面板地址', 'text', {placeholder: s.detected_url, hint: '用在同步地址和订阅链接里，不填就用浏览器里的地址。'}]], s, async v => { await api('settings/save', v); info.name = v.name; });
  return [head('系统设置', h('button', {class: 'main', onclick: open}, '编辑')), h('div', {class: 'card'}, h('p', {}, '面板名称：' + s.name), h('p', {}, '面板地址：' + (s.public_url || s.detected_url + '（自动识别）')), h('p', {style: 'margin-bottom:0'}, '版本：' + s.version)),
    h('div', {class: 'card'}, h('h2', {}, '备份'), h('p', {style: 'margin:0'}, '在面板服务器上运行安装脚本，选择「备份」。备份里有所有用户的密钥，请妥善保管。'))];
}

async function logs() {
  return [head('操作记录'), table(['时间', '管理员', '操作'], (await api('logs')).map(l => [time(l.at), l.admin, l.action]), '还没有记录')];
}

client('info').then(i => { info = i; document.title = i.name + ' 管理后台'; }).catch(() => {}).finally(() => session.token ? show() : login());
