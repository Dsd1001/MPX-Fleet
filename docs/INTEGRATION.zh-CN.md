# 把引擎做进自己的客户端

`mpx-fleet-core-*` 里有两个程序，选一个就行：

| 程序 | 做什么 | 适合 |
|---|---|---|
| `mpx-client` | 运行**一条**隧道。配置由你提供 | 想自己处理订阅和界面 |
| `mpx-fleet` | 同步订阅、自动更新、运行**全部**隧道 | 只想加一个界面 |

两个都是独立的程序，由你的客户端作为子进程启动，用标准输入和输出通信，每行一个 JSON。它们不修改系统网络，不需要管理员权限。

| 系统 | 文件 |
|---|---|
| Linux | `amd64/` `arm64/`，静态编译 |
| Windows | `amd64/` `arm64/`，不会弹出黑窗口 |
| macOS | `arm64/` `amd64/`，macOS 12 以上。可以用 `lipo -create` 合并，要和你的 App 一起签名 |
| Android | `jniLibs/`，Android 7.0 以上，见[Android](#android) |

iOS 不允许启动子进程，没有提供。需要的话可以直接用 Go 包 `engine/client`。

许可证是 BSD 3-Clause，可以用在闭源软件里，请附上 `LICENSE`。

## 取得配置

用户只要给你一条订阅链接。两种面板的[接口](../api/README.md)相同，Xboard 平时用的订阅链接也可以：

1. 给链接加上参数 `flag=mpx`，用 `GET` 请求，得到 `tunnels`。
2. `tunnels` 里的**每一项原样**交给一个 `mpx-client run`。
3. 每 60 秒重新取一次，`revision` 变了就更新引擎。

已经登录 Xboard 的客户端可以直接用 `getSubscribe` 回复里的 `mpx`，内容相同。

## mpx-client

```
mpx-client run          从标准输入读配置，直到收到结束信号
mpx-client validate     只检查配置
mpx-client version
```

启动后写入一行配置。**以后再写一行新的配置就会更新**，不需要重启：只改落地时，隧道和其他落地的连接都不会断。

关闭标准输入**不会**让它停止。要停止就发送结束信号（Windows 上直接结束进程）。请确保你的程序退出时，它也会退出。

```jsonc
{
  "schema_version": 4, "kind": "tunnel", "id": "1", "name": "香港",
  "tunnel": {
    "transport_key": "64 位十六进制",
    "scheduler_mode": "auto",                       // auto aggregate protect weighted
    "relays": [{"host": "192.0.2.10", "port": 8849}] // 1-8 台，只能是 IPv4
  },
  "landings": {"entries": [{"route": "l1", "name": "办公室", "listen_port": 21001}]}
}
```

`weighted` 要求每台中转机都有 `download_mbps`。想换本地端口，直接修改 `listen_port`。

输出的每一行是一个事件，看 `kind`：

| `kind` | 含义 |
|---|---|
| `connecting` | 正在建立隧道 |
| `listening` | 已连接 |
| `stats` | 已连接，每秒一次，带有统计 |
| `reconnecting` | 断开了，会一直重试。`message` 是原因 |
| `config_applied` | 新的配置已生效 |
| `config_rejected` | 新的配置有错，继续使用原来的 |
| `warning` | 例如本地端口被占用，会自动重试 |
| `error` | 无法继续，程序会退出 |

`reconnecting` 的 `reason` 需要处理：

- `"key"`：密钥已更换或账号不能用了，**马上重新取一次配置**。
- `"devices"`：同时在线的设备太多。

常用的统计：

| 字段 | 含义 |
|---|---|
| `paths` | 正在使用的中转机数量 |
| `path_stats[].rtt_ms` | 每条线路的延迟 |
| `entries[].sent` `received` | 每个落地的上传和下载字节数 |
| `entries[].connections` | 正在使用的连接数 |
| `entries[].port_error` | 端口现在打不开的原因 |
| `entries[].last_error` | 最近一次失败的原因，恢复后也会保留 |

不认识的字段请忽略，以后可能增加。

## mpx-fleet agent

```
mpx-fleet agent --state <文件夹> --platform <windows|macos|android|linux> --app-version <你的版本号>
```

`--state` 要用只有你的 App 能读的文件夹，里面有订阅链接和密钥。标准输入关闭时它会断开隧道并退出，所以不会留下孤儿进程。

每个命令一行，`id` 由你决定，回复里会带回来：

```json
{"id": 1, "do": "subscribe", "link": "https://panel.example.com/s/…"}
{"id": 1, "ok": true}
{"id": 2, "do": "connect"}
{"id": 2, "ok": false, "error": {"code": "invalid", "message": "请先添加订阅"}}
```

| 命令 | 参数 | 说明 |
|---|---|---|
| `subscribe` | `link` | 添加或更换订阅。不带协议的链接使用 HTTPS，`flag=mpx` 会自动加上 |
| `unsubscribe` | | 断开并删除订阅 |
| `connect` `disconnect` | | 会记住，下次启动时自动恢复 |
| `refresh` | | 马上同步一次。平时会自动同步 |
| `port` | `tunnel` `route` `port` | 换本地端口，0 是恢复 |
| `landing` | `tunnel` `route` `on` | 在这台设备上启用或停用一个落地，`on` 是 `true` 或 `false` |

`message` 可以直接显示给用户。`code` 是接口的错误码，或 `invalid`（填写有误）、`failed`（例如连不上面板，或链接里没有 MPX 隧道）。

另外有两种主动输出的行：

- `{"log": {"at": 1790000000, "text": "香港：已连接"}}`：给用户看的日志，不含密钥。
- `{"state": {…}}`：全部状态，变化时输出，最多每秒一次。界面只要显示最后一次的就行。

```jsonc
{"state": {
  "version": "1.0.0", "engine": "1.0.0",
  "subscribed": true,                // 有没有订阅
  "name": "示例面板",
  "site": "panel.example.com",       // 只有域名，不含链接
  "account": {"name": "alice", "status": "active", "expires_at": 0, "traffic": {"used": 1, "limit": 0}},
  "notice": "",                      // 账号为什么不能用，例如「流量已用完」
  "problem": "",                     // 连不上面板，或订阅链接已失效
  "connect": true,                   // 用户想要连接
  "tunnels": [{
    "id": "1", "name": "香港",
    "state": "connected",            // off connecting connected reconnecting error
    "message": "", "paths": 1, "relays": 2, "rtt_ms": 38.4,
    "lines": [                       // 每条线路，顺序固定。只有隧道连上时才有。第一次连接的线路另有 "connecting": true
      {"connected": true, "rtt_ms": 38.4, "sent": 1, "received": 1, "reconnects": 0},
      {"connected": false, "rtt_ms": 0, "sent": 1, "received": 1, "reconnects": 2}
    ],
    "details": {"scheduler": "auto", "connections": 2, "retransmits": 0, "pending_bytes": 0, "reorder_bytes": 0, "reorder_peak": 0},
    "entries": [{"route": "l1", "name": "办公室", "port": 1080, "panel_port": 21001, "connections": 2, "sent": 1, "received": 1, "problem": "", "off": false}]
  }],
  "update": {"version": "1.1.0", "url": "https://…"}   // 面板设置了更新的版本时才有
}}
```

[`client/`](../client) 就是只用这些命令做出来的完整客户端，可以参考。

## Android

Android 只允许运行随 App 安装的程序，所以文件名是 `lib*.so`，但它们是**普通的程序，不是动态库**，不能用 `System.loadLibrary`。

1. 把 `jniLibs/` 放进 `app/src/main/`。
2. 让系统安装时解压它们：

   ```kotlin
   android { packaging { jniLibs { useLegacyPackaging = true } } }
   ```

3. 从 `applicationInfo.nativeLibraryDir` 启动：

   ```kotlin
   ProcessBuilder(File(applicationInfo.nativeLibraryDir, "libmpxclient.so").path, "run")
       .apply { environment()["GOGC"] = "400"; environment()["GOMEMLIMIT"] = "256MiB" }
       .start()
   ```

4. 放在前台服务里运行，否则 App 到后台后会被系统结束。

如果你的 App 是 VPN：用 `addDisallowedApplication(packageName)` 排除自己，否则隧道的流量会再次进入 VPN。

## 用在代理客户端里

让代理核心的服务器地址指向 `127.0.0.1:<listen_port>`。Xboard 版里节点的地址本来就是这样，不需要改写订阅。

- 先启动引擎，再启动代理核心。
- 使用 TUN 时，让引擎的进程或中转机的 IP 直连。
- 没有对应隧道的节点不受影响。
