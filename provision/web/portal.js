import {h, session, client, act, toast, copy, dialog, confirmed, bytes, day, platforms, devices, signIn} from './app.js';

const root = document.getElementById('root');
let info = {name: 'MPX', features: []};
const states = {
  disabled: '账号已停用，请联系管理员。', expired: '账号已到期，请联系管理员续期。',
  traffic: '流量已经用完，请联系管理员。', no_group: '还没有给你开放落地，请联系管理员。',
};

session.ended = () => start();

function register() {
  const field = (label, attributes) => { const input = h('input', {required: true, ...attributes}); return [input, h('label', {class: 'field'}, h('span', {}, label), input)]; };
  const [invite, a] = field('邀请码'), [name, b] = field('账号', {autocomplete: 'username'}), [password, c] = field('密码（至少 8 位）', {type: 'password', minlength: 8, autocomplete: 'new-password'});
  const error = h('p', {class: 'error', role: 'alert'});
  const d = dialog('用邀请码注册', h('form', {onsubmit: async e => {
    e.preventDefault(); error.textContent = '';
    try { await client('register', {invite: invite.value, account: name.value.trim(), password: password.value}); d.close(); toast('注册成功，请登录'); }
    catch (x) { error.textContent = x.message; }
  }}, a, b, c, error, h('button', {class: 'main'}, '注册')));
}

async function downloads() {
  const {items} = await client('downloads');
  if (!items.length) return null;
  return h('div', {class: 'card'}, h('h2', {}, '下载客户端'), items.map(i => h('div', {class: 'row between', style: 'padding:6px 0'},
    h('div', {}, h('b', {}, platforms[i.platform] || i.platform), ' ', h('span', {class: 'soft'}, i.version), i.notes && h('small', {}, i.notes)),
    h('a', {href: /^https?:/.test(i.url) ? i.url : '#', rel: 'noreferrer'}, '下载'))));
}

async function start() {
  if (session.token) return home();
  signIn(root, info.name, home, h('div', {class: 'row', style: 'margin-top:12px;justify-content:center'}, h('button', {class: 'link', onclick: register}, '用邀请码注册')));
  const d = await downloads().catch(() => null);
  if (d) root.querySelector('.login')?.append(d);
}

let tab = 'landings';
async function home() {
  let c, list, link;
  try { [c, list, link] = await Promise.all([client('config'), client('devices'), client('link')]); }
  catch (e) { if (session.token) { root.replaceChildren(h('div', {class: 'empty'}, e.message)); } return; }
  const a = c.account, used = a.traffic.used, limit = a.traffic.limit;
  const page = h('main', {style: 'max-width:900px'});
  const tabs = {landings: '我的落地', devices: '我的设备', account: '账号'};
  const nav = h('nav', {}, Object.entries(tabs).map(([id, text]) => h('button', {class: tab === id && 'on', onclick: () => { tab = id; home(); }}, text)));
  const notice = states[a.status] && h('div', {class: 'card warn'}, states[a.status]);
  if (tab === 'landings') {
    const entries = c.tunnels.flatMap(t => t.landings.entries.map(l => ({...l, tunnel: t.name})));
    page.append(...[notice, h('div', {class: 'card'}, h('h2', {}, '我的落地'),
      entries.length ? h('div', {class: 'scroll'}, h('table', {}, h('tr', {}, ['名称', '隧道', '本地地址', ''].map(t => h('th', {}, t))),
        entries.map(l => h('tr', {}, h('td', {}, l.name), h('td', {}, l.tunnel), h('td', {}, h('code', {}, '127.0.0.1:' + l.listen_port)),
          h('td', {class: 'act'}, h('button', {class: 'link', onclick: () => copy('127.0.0.1:' + l.listen_port)}, '复制')))))) : h('div', {class: 'empty'}, '现在没有可用的落地'),
      h('small', {}, '在装了客户端并已连接的设备上，访问本地地址就等于访问对应的落地。')), await downloads().catch(() => null)].filter(Boolean));
  } else if (tab === 'devices') {
    page.append(h('div', {class: 'card'}, h('h2', {}, '我的设备 ', h('span', {class: 'soft'}, list.devices.length + (list.limit ? ' / ' + list.limit : ''))), devices(list.devices, async d => { await client('devices/remove', {id: d.id}); toast('已移除'); home(); })),
      h('div', {class: 'card'}, h('h2', {}, '个人链接'), h('p', {class: 'soft', style: 'margin-top:0'}, '在客户端里选「个人链接」并粘贴它，不需要输入密码。链接等于通行证，不要发给别人。'),
        h('div', {class: 'row'}, h('button', {class: 'main', onclick: () => copy(link.url)}, '复制链接'), h('button', {class: 'bad', onclick: act(async () => {
          if (!await confirmed('重置个人链接', '旧链接会马上失效，用旧链接的设备要重新添加；登录的设备会自动恢复。', '重置')) return;
          await client('link/reset', {}); toast('已重置'); home();
        })}, '重置'))));
  } else {
    const old = h('input', {type: 'password', autocomplete: 'current-password', required: true}), next = h('input', {type: 'password', autocomplete: 'new-password', minlength: 8, required: true});
    page.append(...[notice, h('div', {class: 'card'}, h('h2', {}, a.name), h('p', {}, '权限组：' + (a.group || '无')), h('p', {}, '到期时间：' + day(a.expires_at)),
      h('p', {style: 'margin-bottom:0'}, '已用流量：' + bytes(used) + (limit ? ' / ' + bytes(limit) : '（不限）')), limit > 0 && h('div', {class: 'meter'}, h('i', {style: `width:${Math.min(100, used / limit * 100)}%`}))),
      h('form', {class: 'card', onsubmit: act(async e => { e.preventDefault(); await client('password', {old: old.value, new: next.value}); toast('密码已修改'); e.target?.reset?.(); old.value = next.value = ''; })},
        h('h2', {}, '修改密码'), h('label', {class: 'field'}, h('span', {}, '现在的密码'), old), h('label', {class: 'field'}, h('span', {}, '新密码（至少 8 位）'), next), h('button', {class: 'main'}, '保存'))].filter(Boolean));
  }
  root.replaceChildren(h('div', {class: 'top'}, h('b', {}, info.name), nav, h('button', {onclick: act(async () => { try { await client('logout', {}); } finally { session.token = null; start(); } })}, '退出')), page);
}

client('info').then(i => { info = i; document.title = i.name; }).catch(() => {}).finally(start);
