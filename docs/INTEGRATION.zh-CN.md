# 把引擎做进自己的客户端

`mpx-fleet-core-*` 里的 `mpx-fleet` 会同步订阅、自动更新配置、运行全部隧道，你只需要加一个界面。

它是独立的程序，由你的客户端作为子进程启动，用标准输入和输出通信，每行一个 JSON。它不修改系统网络，不需要管理员权限。

**配置只在这个程序里面解密。** 它不会把密钥、中转机地址和订阅链接交给你的界面，也不会写进日志。面板只回应官方构建的程序，所以请直接使用发布页里的文件，不要自己编译。

| 系统 | 文件 |
|---|---|
| Linux | `amd64/` `arm64/`，静态编译 |
| Windows | `amd64/` `arm64/`，不会弹出黑窗口 |
| macOS | `arm64/` `amd64/`，macOS 12 以上。可以用 `lipo -create` 合并，要和你的 App 一起签名 |
| Android | `jniLibs/`，Android 7.0 以上，见[Android](#android) |

iOS 不允许启动子进程，没有提供。

许可证是 BSD 3-Clause，可以用在闭源软件里，请附上 `LICENSE`。

## mpx-fleet agent

```
mpx-fleet agent --state <文件夹> --platform <windows|macos|android|linux> --app-version <你的版本号>
```

`--state` 要用只有你的 App 能读的文件夹。里面的内容是加密的，密钥由系统保管：Windows 用 DPAPI，macOS 用钥匙串，Linux 绑定这台机器。你也可以自己保管，启动时用环境变量 `MPX_STORE_KEY` 传入 64 位十六进制，Android 必须这样做。标准输入关闭时它会断开隧道并退出，所以不会留下孤儿进程。

你的客户端自己有开关、自己决定端口（例如代理客户端）时，再加上 `--embedded`：

- 每个落地自动用一个空闲的本地端口，被别的程序抢先占用时自动换一个，不会和其他软件冲突。真正的端口在状态的 `port` 里，面板里填的是 `panel_port`。
- 启动后不会自己连接，每次都等 `connect`。没有连接时也不会定时访问面板。

每个命令一行，`id` 由你决定，回复里会带回来：

```json
{"id": 1, "do": "subscribe", "link": "https://panel.example.com/s/…"}
{"id": 1, "ok": true}
{"id": 2, "do": "connect"}
{"id": 2, "ok": false, "error": {"code": "invalid", "message": "请先添加订阅"}}
```

| 命令 | 参数 | 说明 |
|---|---|---|
| `subscribe` | `link` | 添加或更换订阅。不带协议的链接使用 HTTPS。会占用一个设备名额 |
| `unsubscribe` | | 断开并删除订阅，归还设备名额 |
| `connect` `disconnect` | `direct` | 会记住，下次启动时自动恢复。`direct` 是 `true` 时，隧道绕开 TUN 虚拟网卡（只对 Windows 有作用） |
| `refresh` | | 马上同步一次。平时会自动同步 |
| `port` | `tunnel` `route` `port` | 换本地端口，0 是恢复 |
| `landing` | `tunnel` `route` `on` | 在这台设备上启用或停用一个落地，`on` 是 `true` 或 `false` |

`message` 可以直接显示给用户。`code` 是接口的错误码（例如 `devices`，设备登记满了），或 `invalid`（填写有误）、`failed`（例如连不上面板，或链接里没有隧道）。

另外有两种主动输出的行：

- `{"log": {"at": 1790000000, "text": "香港：已连接"}}`：给用户看的日志，不含密钥和中转机地址。
- `{"state": {…}}`：全部状态，变化时输出，最多每秒一次。界面只要显示最后一次的就行。

```jsonc
{"state": {
  "version": "1.1.0", "engine": "1.1.0",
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
    "message": "", "reason": "",     // 出口拒绝这台设备时：key（密钥已更换，会自动处理）或 devices（同时在线的设备太多）
    "paths": 1, "relays": 2, "rtt_ms": 38.4,
    "lines": [                       // 每条线路，顺序固定。只有隧道连上时才有。第一次连接的线路另有 "connecting": true
      {"connected": true, "rtt_ms": 38.4, "sent": 1, "received": 1, "reconnects": 0},
      {"connected": false, "rtt_ms": 0, "sent": 1, "received": 1, "reconnects": 2}
    ],
    "details": {"scheduler": "auto", "connections": 2, "retransmits": 0, "pending_bytes": 0, "reorder_bytes": 0, "reorder_peak": 0},
    "entries": [{"route": "l1", "name": "办公室", "port": 1080, "panel_port": 21001, "connections": 2, "sent": 1, "received": 1, "problem": "", "off": false}]
  }],
  "update": {"version": "1.2.0", "url": "https://…"}   // 面板设置了更新的版本时才有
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
   ProcessBuilder(File(applicationInfo.nativeLibraryDir, "libmpxfleet.so").path, "agent", "--state", …)
       .apply { environment()["GOGC"] = "400"; environment()["GOMEMLIMIT"] = "256MiB"; environment()["MPX_STORE_KEY"] = key }
       .start()
   ```

4. 放在前台服务里运行，否则 App 到后台后会被系统结束。

如果你的 App 是 VPN：用 `addDisallowedApplication(packageName)` 排除自己，否则隧道的流量会再次进入 VPN。

## 用在代理客户端里

让代理核心的服务器地址指向 `127.0.0.1:<listen_port>`。Xboard 版里节点的地址本来就是这样，不需要改写订阅。

- 先启动引擎，再启动代理核心。
- 使用 TUN 时：Windows 用 `{"do":"connect","direct":true}`，并加一条让引擎的进程直连的规则（面板的请求和用域名的中转机会用到）；Android 见上面。
- 没有对应隧道的节点不受影响。
