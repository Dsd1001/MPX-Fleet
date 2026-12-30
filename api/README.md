# MPX Fleet 接口规范（版本 1）

MPX Provision 和 Xboard 插件实现的是**同一套接口**，所以同一个客户端、同一个出口程序对两边都能用。
`api/conformance.py` 是这份规范的自动测试，两个后端都必须通过。

只有两个接口：

- [订阅接口](#订阅接口)：给 App 和第三方客户端用。一条链接，不需要登录
- [出口接口](#出口接口)：给 `mpx-exit` 用

## 共同约定

- 内容都是 UTF-8 的 JSON。时间是 Unix 秒，流量是字节，`0` 表示不限（到期时间的 `0` 是永不过期）。
- 出错时 HTTP 状态码不是 2xx，内容是 `{"error":{"code":"…","message":"给用户看的中文"}}`。程序只判断 `code`。
- 版本 1 以后**只增加字段，不改名、不删除**。遇到不认识的字段要忽略。不兼容的改动会使用新的 `api` 数字。
- 订阅链接、同步地址和密钥都等于通行证。请使用 HTTPS，不要写进日志。

| code | 状态码 | 含义 |
|---|---|---|
| `not_found` | 404 | 链接无效或已重置 |
| `invalid` | 400 | 请求内容不对 |
| `rate_limited` | 429 | 请求太多，稍后再试 |
| `internal` | 500 | 面板出错了，稍后再试 |

## 订阅接口

每个用户有一条**订阅链接**。客户端只需要它，用 `GET` 请求，请求时把参数 `flag` 设为 `mpx`，其他参数原样保留：

| 面板 | 用户拿到的链接 | 客户端请求 |
|---|---|---|
| Provision | `https://panel.example.com/api/v1/mpx/sub/<token>` | `…/sub/<token>?flag=mpx` |
| Xboard | 平时用的订阅链接，例如 `https://panel.example.com/s/<token>` | `…/s/<token>?flag=mpx` |
| Xboard | `https://panel.example.com/api/v1/mpx/sub/<token>`，由管理员在插件里复制 | `…/sub/<token>?flag=mpx` |

`flag=mpx` 告诉 Xboard 返回隧道而不是节点。三种链接返回的内容格式完全相同：

```json
{
  "api": 1,
  "name": "示例面板",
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
  ],
  "downloads": [{"platform": "windows", "version": "1.0.0", "url": "https://…", "sha256": "", "notes": ""}]
}
```

- `name` 是面板的名称，用来显示。
- `tunnels` 里的**每一项可以原样交给引擎** `mpx-client run`，不需要改写。
- 每个落地变成设备上的 `127.0.0.1:<listen_port>`，TCP 和 UDP 都可以用。面板保证同一个用户的端口不重复。
- `status`：`active` 正常；`disabled` 停用；`expired` 到期；`traffic` 流量用完；`no_group` 没有可用的落地。不是 `active` 时 `tunnels` 是空的。
- `device_limit` 是可以同时在线的设备数，由出口限制。
- `downloads` 是管理员填写的客户端下载地址，可能是空的，客户端可以用它提醒更新。

**客户端应该这样同步：**

1. 每 `interval` 秒取一次。`revision` 只随 `tunnels` 变化，变了才需要更新引擎。
2. 引擎报告 `"reason":"key"` 时说明密钥已更换，马上重新取一次；`"reason":"devices"` 说明同时在线的设备太多。
3. 链接失效时停止使用，让用户换新的链接。失效的回复是 `not_found`；Xboard 自己的订阅链接则是 403，`message` 是 `token is error`。
4. 其他错误（面板停机、网络不通）时，继续使用上次的内容。
5. 回复不是上面的 JSON，说明这个面板没有 MPX（Xboard 没有启用插件时会返回节点）。

重置订阅后旧链接立即失效，密钥也全部更换。

### 已经登录 Xboard 的客户端

自己做了 Xboard 登录的客户端不需要再处理订阅链接：`GET /api/v1/user/getSubscribe` 的回复里有一个 `mpx`，内容和上面完全相同。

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
