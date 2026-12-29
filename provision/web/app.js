// Shared by the portal and the admin pages. Text from the server only ever
// becomes text nodes, never HTML.
export function h(tag, attributes, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attributes || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (k === 'value' || k === 'checked') e[k] = v;
    else e.setAttribute(k, v === true ? '' : v);
  }
  e.append(...children.flat(3).filter(c => c !== null && c !== undefined && c !== false));
  return e;
}

export const session = {
  get token() { return localStorage.getItem('mpx-token'); },
  set token(v) { v ? localStorage.setItem('mpx-token', v) : localStorage.removeItem('mpx-token'); },
  ended: () => {},
};

export async function call(path, data, method) {
  const headers = {};
  if (session.token) headers.Authorization = 'Bearer ' + session.token;
  if (data !== undefined) headers['Content-Type'] = 'application/json';
  let response, out;
  try {
    response = await fetch(path, {method: method || (data === undefined ? 'GET' : 'POST'), headers, body: data === undefined ? undefined : JSON.stringify(data)});
    out = await response.json();
  } catch { throw new Error('连不上服务器，请稍后再试'); }
  if (response.ok) return out;
  if (out.error?.code === 'unauthorized') { session.token = null; session.ended(); }
  throw new Error(out.error?.message || '出错了');
}
export const client = (path, data) => call('/api/v1/mpx/' + path, data);

export function toast(text) {
  document.querySelector('.toast')?.remove();
  const t = h('div', {class: 'toast', role: 'status'}, text);
  (document.querySelector('dialog[open]') || document.body).append(t);
  setTimeout(() => t.remove(), 3000);
}

export async function copy(text) {
  try { await navigator.clipboard.writeText(text); }
  catch { // plain http has no clipboard
    const area = h('textarea', {style: 'position:fixed;opacity:0'});
    area.value = text;
    (document.querySelector('dialog[open]') || document.body).append(area);
    area.select(); document.execCommand('copy'); area.remove();
  }
  toast('已复制');
}

export const act = f => async e => {
  const b = e?.currentTarget; if (b) b.disabled = true;
  try { await f(e); } catch (error) { toast(error.message); } finally { if (b) b.disabled = false; }
};

export function dialog(title, ...content) {
  const d = h('dialog', {}, h('div', {class: 'row between', style: 'margin-bottom:14px'}, h('h2', {style: 'margin:0'}, title), h('button', {class: 'link', type: 'button', onclick: () => d.close()}, '关闭')), ...content);
  d.addEventListener('close', () => d.remove());
  document.body.append(d); d.showModal();
  return d;
}

export function confirmed(title, text, button) {
  return new Promise(resolve => {
    let yes = false;
    const d = dialog(title, h('p', {}, text), h('div', {class: 'row', style: 'justify-content:flex-end'}, h('button', {class: 'bad', onclick: () => { yes = true; d.close(); }}, button || '确定')));
    d.addEventListener('close', () => resolve(yes));
  });
}

export function bytes(n) {
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  let i = 0;
  while (n >= 1024 && i < 5) { n /= 1024; i++; }
  return (i ? n.toFixed(n < 10 ? 2 : 1) : n) + ' ' + units[i];
}
export const day = t => t ? new Date(t * 1000).toLocaleDateString('zh-CN') : '永久';
export const time = t => t ? new Date(t * 1000).toLocaleString('zh-CN', {hour12: false}) : '从未';
export const platforms = {windows: 'Windows', macos: 'macOS', android: 'Android', linux: 'Linux', ios: 'iOS', other: '其他'};

export function devices(items, remove) {
  if (!items.length) return h('div', {class: 'empty'}, '还没有登录过的设备');
  return h('div', {class: 'scroll'}, h('table', {}, h('tr', {}, ['设备', '系统', '版本', '最近使用', ''].map(t => h('th', {}, t))),
    items.map(d => h('tr', {}, h('td', {}, d.name), h('td', {}, platforms[d.platform] || d.platform), h('td', {}, d.version || '—'), h('td', {}, time(d.last_seen)),
      h('td', {class: 'act'}, h('button', {class: 'link bad', onclick: act(async () => {
        if (await confirmed('移除设备', `移除「${d.name}」后它会马上断开，要重新登录才能使用。`, '移除')) await remove(d);
      })}, '移除'))))));
}

export function signIn(root, title, done, extra) {
  const error = h('p', {class: 'error', role: 'alert'});
  const name = h('input', {autocomplete: 'username', required: true}), password = h('input', {type: 'password', autocomplete: 'current-password', required: true});
  const button = h('button', {class: 'main', style: 'width:100%'}, '登录');
  root.replaceChildren(h('div', {class: 'login'}, h('div', {class: 'card'}, h('h1', {style: 'margin-bottom:18px'}, title),
    h('form', {onsubmit: async e => {
      e.preventDefault(); error.textContent = ''; button.disabled = true;
      try {
        const r = await client('login', {account: name.value.trim(), password: password.value});
        session.token = r.token; await done(r);
      } catch (x) { error.textContent = x.message; button.disabled = false; }
    }}, h('label', {class: 'field'}, h('span', {}, '账号'), name), h('label', {class: 'field'}, h('span', {}, '密码'), password), error, button), extra)));
  name.focus();
}
