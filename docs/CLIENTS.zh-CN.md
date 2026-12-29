# 客户端

登录后，每个落地会变成设备上的一个地址，例如 `127.0.0.1:21001`。把软件里原来的服务器地址改成它，流量就会走隧道。TCP 和 UDP 都可以用。

客户端不修改系统代理，也不需要 VPN 权限。

## Windows

运行 `MPX-Fleet-*-Windows-Setup.exe`，不需要管理员权限。如果提示「Windows 已保护你的电脑」，点「更多信息 → 仍要运行」：安装包没有购买代码签名证书。

关闭窗口后会留在右下角托盘里继续运行。需要 64 位的 Windows 10 或 11。

## macOS

打开 `MPX-Fleet-*-macOS.dmg`，把 MPX Fleet 拖到「应用程序」。安装包没有经过 Apple 公证，第一次打开会被拦住：到「系统设置 → 隐私与安全性」，在下方点「仍要打开」。

关闭窗口后会留在菜单栏里继续运行。

## Android

手机一般安装 `arm64-v8a` 的 APK，很旧的手机用 `armeabi-v7a`。需要 Android 7.0 以上。

建议在「设置 → 允许后台运行」里打开权限，否则锁屏后系统可能会断开隧道。同时使用代理软件时，把 MPX Fleet 设为不代理的应用。

## Linux

```bash
# ARM 服务器把 amd64 换成 arm64
curl -fLo mpx-fleet https://github.com/Dsd1001/mpx-fleet/releases/latest/download/mpx-fleet-linux-amd64
chmod +x mpx-fleet
sudo ./mpx-fleet install
```

它会装成开机自动运行的服务，然后让你登录。之后用这些命令：

```bash
sudo mpx-fleet status               # 账号、落地和本地端口
sudo mpx-fleet connect              # 连接 / disconnect 断开
sudo mpx-fleet port 办公室 1080     # 换一个本地端口，填 0 恢复
sudo mpx-fleet logs                 # 日志
sudo mpx-fleet logout               # 退出登录
sudo mpx-fleet uninstall            # 卸载
```

更新时下载新版本，再运行一次 `sudo ./mpx-fleet install`，登录和设置不变。

没有 systemd 的系统（例如路由器、容器）可以在前台运行 `mpx-fleet run`，在另一个窗口使用上面的命令，不需要 `sudo`。

## 登录方式

- **账号登录**：填面板地址、账号和密码。Xboard 面板用邮箱。有邀请码的可以直接注册。
- **个人链接**：在用户网页里复制，或向管理员索取。不会出现在设备列表里，但同时在线时仍然计入设备数。

## 常见问题

**端口被其他程序占用。** 点那个落地，换一个端口。只在这台设备上有效。

**同时在线的设备太多。** 在「设置 → 已登录的设备」里移除不用的，或请管理员增加设备数。

**密钥已更换。** 有人移除了设备或重置了链接，客户端会自动取到新的，不需要处理。

**连不上面板。** 隧道会继续使用上次的配置。面板恢复后自动更新。
