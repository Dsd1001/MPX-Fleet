# 从源码构建和测试

| 文件夹 | 内容 |
|---|---|
| `src/` | Rust：协议引擎、`mpx-exit` 出口、`mpx-fleet` 客户端，`mpx-client` 只用于测试 |
| `examples/` | 测试工具：`ask` 模拟客户端向面板提问，`rig` 和 `load` 测速度 |
| `provision/` | Rust：MPX Provision，网页在 `web/`，不需要编译 |
| `xboard/` | PHP：Xboard 插件和它的测试 |
| `client/` | Flutter：Windows、macOS 和 Android 的界面 |
| `api/` | 接口规范，和两种面板共用的测试 |
| `scripts/` | 安装脚本和构建脚本 |

需要 Rust 1.97 以上。给 Linux 和 Windows 构建还要 zig 和 `cargo install cargo-zigbuild`，并用 `rustup target add` 装好对应的目标，名字见 `scripts/build-core.sh`。界面需要 Flutter 3.50 以上；Android 还需要 SDK 和 NDK；macOS 需要 Xcode。

## 构建

```bash
./scripts/build-linux.sh        # 出口、面板、Linux 客户端和安装脚本
./xboard/pack.sh                # Xboard 插件
./scripts/build-cores.sh        # 给其他客户端用的引擎核心
./scripts/build-macos.sh        # macOS 客户端
./scripts/build-android.sh      # Android 客户端
```

结果都在 `dist/`。Windows 安装包由 GitHub Actions 构建，步骤见 `.github/workflows/build.yml`。

安装脚本会核对程序的 SHA-256。把自己构建的 `mpx-exit-linux-amd64` 和 `dist/install-exit.sh` 放在同一个文件夹里运行，就会使用它，不会下载。

### 客户端签名密钥

面板只回应带有正确签名的客户端。没有签名密钥也能编译，但客户端读不了任何订阅。官方的私钥不公开，自己构建的话：

```bash
cargo run --example ask key     # 第一段是私钥，第二段是公钥
```

- 私钥放在 `~/.mpx-fleet-client-key`，或构建时设置环境变量 `MPX_CLIENT_KEY`。GitHub Actions 用同名的 Secret。
- 公钥填进 Xboard 插件的「客户端公钥」；Provision 用环境变量 `MPX_CLIENT_PUBLIC_KEY`。

之后面板只认你自己构建的客户端。

### Android 签名

自己发布 Android 版本要用自己的密钥，并一直使用同一把，否则旧版本不能直接更新：

```bash
keytool -genkeypair -storetype PKCS12 -keystore key.p12 -alias mpx-fleet -keyalg RSA -keysize 3072 -validity 18000
MPX_KEYSTORE=$PWD/key.p12 MPX_KEY_PASSWORD=… ./scripts/build-android.sh
```

## 测试

```bash
cargo clippy --workspace --all-targets && cargo test --workspace
./provision/conformance.sh                    # 真实的面板、出口和客户端，走一遍全部接口
./xboard/test/conformance.sh <xboard 目录>     # 同样的测试，用 Xboard 和插件
(cd client && flutter test)
sudo ./scripts/test/install.sh dist           # 安装、使用、更新和卸载；只在临时的 Linux 机器上运行
```

`xboard/test/conformance.sh` 需要一份**全新**的 Xboard，已经装好 PHP 依赖。它会建立自己的 SQLite 数据库，不要用在正式的面板上。

`api/conformance.py` 可以用来测试其他实现了这套接口的面板，见文件开头的说明。

## 发布新版本

1. 修改 `Cargo.toml`、`client/pubspec.yaml`、`client/lib/main.dart` 里的版本号；插件有改动时，还有 `xboard/MpxFleet/config.json`。
2. 构建全部文件，上传到 `v版本号` 的 Release。`install-*.sh` 的文件名不能改，安装命令和更新都会用到。
