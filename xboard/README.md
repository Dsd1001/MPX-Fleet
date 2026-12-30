# MPX Fleet 的 Xboard 插件

安装和使用见 [Xboard 版教程](../docs/XBOARD.zh-CN.md)。

    MpxFleet/              插件
    pack.sh                打包到 ../dist/mpx-fleet-xboard-版本.zip
    test/conformance.sh    在一份全新的 Xboard 里建测试面板，运行全部测试

| 地址 | 谁用 |
|---|---|
| 订阅链接加 `flag=mpx`、`/api/v1/mpx/…` | 客户端和出口，见[接口规范](../api/README.md) |
| `/api/v2/<后台路径>/mpx/…` | 插件管理页，需要管理员登录 |

数据在五张 `mpx_` 开头的表里，卸载插件不会删除。
