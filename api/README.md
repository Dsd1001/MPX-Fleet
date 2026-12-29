# MPX Fleet 接口规范（版本 1）

MPX Provision 和 Xboard 插件实现的是**同一套接口**，所以同一个客户端、同一个出口程序对两边都能用。
`api/conformance.py` 是这份规范的自动测试，两个后端都必须通过。

- [客户端接口](#客户端接口)：给 App 和第三方客户端用
- [出口接口](#出口接口)：给 `mpx-exit` 用

## 共同约定

- 地址前缀是 `<面板地址>/api/v1/mpx`，例如 `https://panel.example.com/api/v1/mpx/info`。
- 请求和回复都是 UTF-8 的 JSON。时间是 Unix 秒，流量是字节，`0` 表示不限（到期时间的 `0` 是永不过期）。
- 出错时 HTTP 状态码不是 2xx，内容是 `{"error":{"code":"…","message":"给用户看的中文"}}`。程序只判断 `code`。
- 版本 1 以后**只增加字段，不改名、不删除**。遇到不认识的字段要忽略。不兼容的改动会使用新的 `api` 数字。
- 令牌、密钥和个人链接都等于通行证。请使用 HTTPS，不要写进日志。

| code | 状态码 | 含义 |
|---|---|---|
| `invalid` | 400 | 请求内容不对 |
| `login_failed` | 401 | 账号或密码不对 |
| `unauthorized` | 401 | 令牌无效或设备已被移除，需要重新登录 |
| `account_disabled` | 403 | 账号被停用 |
| `device_limit` | 409 | 登录的设备已满，先移除一台 |
| `not_found` | 404 | 地址、链接或对象不存在 |
| `rate_limited` | 429 | 尝试太多次，稍后再试 |

## 客户端接口

需要登录的接口带请求头 `Authorization: Bearer <token>`。

### `GET /info`

不需要登录。客户端用它确认填写的地址是对的。

```json
{"api": 1, "name": "示例面板", "edition": "provision", "features": ["login", "link", "devices", "password", "register", "downloads"]}
```

`edition` 是 `provision` 或 `xboard`，只用于显示。`features` 里没有的功能就不要调用：

| 功能 | 接口 | Provision | Xboard |
|---|---|---|---|
| `login` | `/login` `/logout` `/config` | ✓ | ✓ |
| `link` | `/link` `/link/reset` `/link/{token}` | ✓ | ✓ |
| `devices` | `/devices` `/devices/remove` | ✓ | ✓ |
| `password` | `/password` | ✓ | 在 Xboard 里修改 |
| `register` | `/register`（需要邀请码） | ✓ | 在 Xboard 里注册 |
| `downloads` | `/downloads` | ✓ | ✓ |

### `POST /login`

```json
{"account": "alice", "password": "…", "device": {"id": "随机生成并保存的标识", "name": "Alice 的手机", "platform": "android", "version": "1.0.0"}}
```

回复 `{"token": "…"}`。Xboard 版的 `account` 是 Xboard 的邮箱。

- `device.id` 是 8–64 个字母、数字或 `-`，由客户端第一次启动时生成。同一个 `id` 再次登录不会多占一台设备。
- 不带 `device` 得到的是网页会话，不占设备数，也不出现在设备列表里。客户端必须带上。
- 设备数已满返回 `device_limit`。`platform` 是 `windows` `macos` `android` `linux` `ios` 或 `other`。

`POST /logout`：让当前令牌失效，回复 `{"ok": true}`。

### `GET /config`

客户端需要的全部内容，一次给齐。`GET /link/{token}` 不需要登录，内容完全相同。

```json
{
  "api": 1,
  "revision": "9f2c…",
  "interval": 60,
  "account": {
    "name": "alice", "group": "默认组", "status": "active",
    "expires_at": 0, "traffic": {"used": 1048576, "limit": 0}, "device_limit": 3
  },
  "tunnels": [
    {
      "schema_version": 4, "kind": "tunnel", "id": "1", "name": "香港",
      "tunnel": {
        "transport_key": "这个用户在这条隧道的专属密钥，64 位十六进制",
        "scheduler_mode": "auto",
        "relays": [{"host": "192.0.2.10", "port": 8849}]
      },
      "landings": {"entries": [{"route": "l1", "name": "办公室", "listen_port": 21001}]}
    }
  ]
}
```

- `tunnels` 里的**每一项可以原样交给引擎** `mpx-client run`，不需要改写。
- 每个落地变成设备上的 `127.0.0.1:<listen_port>`，TCP 和 UDP 都可以用。面板保证同一个用户的端口不重复。
- `status`：`active` 正常；`disabled` 停用；`expired` 到期；`traffic` 流量用完；`no_group` 没有可用的落地。不是 `active` 时 `tunnels` 是空的。
- `revision` 只随 `tunnels` 变化。客户端每 `interval` 秒取一次，`revision` 变了才更新引擎。
- 引擎报告 `"reason":"key"` 时说明密钥已更换，应该立即重新取一次；`"reason":"devices"` 说明同时在线的设备太多。

### 个人链接

个人链接是一条网址，打开就是上面的配置，方便不想输密码的设备和第三方客户端。

- `GET /link` → `{"url": "https://panel.example.com/api/v1/mpx/link/…"}`
- `POST /link/reset` → 新的 `{"url": "…"}`。旧链接立即失效，这个用户的密钥也全部更换。

### 设备

- `GET /devices` → `{"limit": 3, "devices": [{"id": "…", "name": "…", "platform": "android", "version": "1.0.0", "last_seen": 1790000000, "current": true}]}`
- `POST /devices/remove`，内容 `{"id": "…"}` → `{"ok": true}`。被移除的设备要重新登录；用户的密钥同时更换，所以它手里的旧配置也不能再用，其他设备会自动取到新的。

设备数的限制有两处：登录的设备不能超过它；出口也按它限制同时在线的设备，包括用个人链接的。

### 可选功能

- `POST /password`，内容 `{"old": "…", "new": "…"}` → `{"ok": true}`
- `POST /register`，内容 `{"account": "…", "password": "…", "invite": "…"}` → `{"ok": true}`，之后正常登录
- `GET /downloads` → `{"items": [{"platform": "windows", "version": "1.0.0", "url": "https://…", "sha256": "…", "notes": "…"}]}`，不需要登录

## 出口接口

出口只需要一个**同步地址** `<面板地址>/api/v1/mpx/exit/<token>`。它每 `interval` 秒（默认 10）发送一次 `POST`：

```json
{
  "version": "1.0.0",
  "boot": "这次启动的随机标识",
  "revision": "正在使用的配置，第一次是空的",
  "problem": "出了问题才有",
  "users": [{"id": "12", "devices": 1, "connections": 8, "up": 1000, "down": 90000}]
}
```

- `devices` 和 `connections` 是现在在线的数量。
- `up` 和 `down` 是**这次启动以来的累计值**。面板记住上次的数字，只加差值；`boot` 变了就从 0 算起。这样网络出错重发也不会重复计算。
- `boot` 为空是安装脚本在检查地址，面板不记录它。

回复是完整配置；`revision` 没有变化时只有 `{"api": 1, "revision": "…", "unchanged": true}`：

```json
{
  "api": 1, "revision": "…", "interval": 10,
  "listen": 8849, "scheduler": "auto", "max_sessions": 1024,
  "routes": [{"name": "l1", "tcp": "192.0.2.20:443", "udp": "192.0.2.20:443"}],
  "access": [{"routes": ["l1"]}],
  "users": [{"id": "12", "key": "64 位十六进制", "devices": 3, "access": 0}]
}
```

- `access` 是几种权限，用户里的 `access` 是它的序号，这样一千个用户也不会重复列出落地。`udp` 不写就和 `tcp` 一样。
- 停用、到期或流量用完的用户不出现在 `users` 里，出口会马上断开他们。密钥或权限改变也会断开，仍有权限的客户端会自动连回来。
- 出口保存最后一次的配置。面板连不上时继续使用它，已有的用户不受影响。
- 地址不存在或已重置时返回 404。
