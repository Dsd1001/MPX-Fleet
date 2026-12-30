# MPX Fleet 的 Xboard 插件

安装和使用见 [Xboard 版教程](../docs/XBOARD.zh-CN.md)。

    MpxFleet/              插件
    pack.sh                打包到 ../dist/mpx-fleet-xboard-版本.zip
    test/conformance.sh    在一份全新的 Xboard 里建测试面板，运行全部测试

| 地址 | 谁用 |
|---|---|
| Xboard 的订阅链接 | 官方客户端得到加密的配置，其他软件得到平时的订阅，见[接口规范](../api/README.md) |
| `/api/v1/sync/…` | 出口，内容加密 |
| `/api/v2/<后台路径>/mpx/…` | 插件管理页，需要管理员登录 |

数据在六张 `mpx_` 开头的表里，卸载插件不会删除。
