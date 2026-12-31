# MPX Fleet

[English](README.md) · 简体中文

多用户、多隧道、多落地的统一管理。一条隧道同时经过多台中转机，把它们的带宽叠加起来，某一台断了也不会中断。

个人使用、自己手填地址的，请用 [MPX Userspace](https://github.com/Dsd1001/mpx-userspace)。

```
用户的设备                中转机（只需要转发 TCP）      隧道出口            落地
127.0.0.1:21001 ──┬──▶ 中转机 1 ──┐
127.0.0.1:21002 ──┼──▶ 中转机 2 ──┼──▶  mpx-exit ──┬──▶ 服务器 A
                  └──▶ 中转机 3 ──┘                └──▶ 服务器 B
        ▲                                 ▲
        └────────── 面板：用户、权限、密钥 ──────────┘
```

## 选一个版本

| | Provision 版 | Xboard 版 |
|---|---|---|
| 适合 | 没有面板，想要一套独立的 | 已经在用 Xboard |
| 面板 | MPX Provision：用户网页和管理后台 | Xboard 插件，在插件管理里操作 |
| 用户和权限 | 自带，按权限组 | 用 Xboard 的用户、套餐和用户组 |
| 流量限制 | 在出口统计 | 沿用 Xboard 节点的统计 |
| 开始使用 | **[Provision 版教程](docs/PROVISION.zh-CN.md)** | **[Xboard 版教程](docs/XBOARD.zh-CN.md)** |

出口程序、安装脚本、订阅接口和客户端，两个版本完全一样。

## 特点

- **每个用户一把密钥。** 停用、到期、流量用完或换组，约十秒内在出口生效并断开，不影响其他人。
- **权限在出口检查。** 用户只能到达允许他用的落地，也看不到落地的真实地址。
- **配置全程加密。** 只有登记过的 MPX Fleet 客户端能解开。浏览器、代理软件和 CDN 看不到中转机、密钥和落地；在 Xboard 里，它们打开同一条链接得到的是平时的订阅。
- **一条订阅链接就能用。** 客户端不用登录，粘贴链接，隧道和落地自动同步。Xboard 直接用原来的订阅链接。
- **集中修改。** 端口、中转机、落地都在面板里改，出口和客户端自动更新。
- **面板断线不影响使用。** 出口和客户端都会沿用最后一次的配置。
- **不改系统网络。** 客户端只在 `127.0.0.1` 上打开端口，不需要 VPN 权限或虚拟网卡。
- **轻。** 面板、出口和引擎用 Rust 写成，每个程序只有几 MB，没有其他依赖。
- **统一的接口。** 两种面板的 [API](api/README.md) 相同，任何客户端都可以对接。

## 下载

都在[发布页](https://github.com/Dsd1001/mpx-fleet/releases/latest)：

| 文件 | 用途 |
|---|---|
| `install-provision.sh` | 安装 MPX Provision 面板 |
| `mpx-fleet-xboard-*.zip` | Xboard 插件 |
| `install-exit.sh` | 安装隧道出口，两个版本通用 |
| `MPX-Fleet-*-Windows-Setup.exe`、`-macOS.dmg`、`-Android-*.apk` | [客户端](docs/CLIENTS.zh-CN.md)。安卓手机一般选 `arm64-v8a` |
| `mpx-fleet-linux-*` | Linux 客户端（命令行） |
| `mpx-fleet-core-*` | 引擎核心，给想做进自己客户端的开发者，见[集成说明](docs/INTEGRATION.zh-CN.md) |

中转机不需要安装任何程序，能把一个 TCP 端口转发到出口就行。

## 文档

- [Provision 版教程](docs/PROVISION.zh-CN.md)
- [Xboard 版教程](docs/XBOARD.zh-CN.md)
- [客户端](docs/CLIENTS.zh-CN.md)
- [把引擎做进自己的客户端](docs/INTEGRATION.zh-CN.md)
- [API 规范](api/README.md)
- [从源码构建和测试](docs/BUILD.zh-CN.md)
- [更新记录](CHANGELOG.md)

## 安全须知

- 面板请使用 HTTPS。客户端和出口从面板领取密钥，配置本身已经加密，但 HTTP 会让登录密码明文传输。
- 隧道的内容用 AES-256-GCM 加密，中转机看不到内容。出口到落地之间是原来的协议，不会额外加密。
- **同步地址**里有所有用户的密钥，只能给出口用。**订阅链接**等同于密码。
- 配置只有带官方签名、并且登记过的设备能解开。签名密钥在官方安装包里，所以如果有人拆开程序，**同时**又拿到某个用户的订阅链接，仍能读到这个用户能用的配置。每台设备都会出现在面板里，可以移除。
- MPX 是自己设计的协议，没有经过第三方安全审计。

## 许可证

[BSD 3-Clause](LICENSE)，用到的其他软件见 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)。发现安全问题请看 [SECURITY.md](SECURITY.md)。
