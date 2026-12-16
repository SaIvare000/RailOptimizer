# RailOptimizer 发布准备

## 自包含连接

- `crates/provider/src/railway/web.rs` 实现 Rust HTTPS、同域查询路径解析、匿名 Cookie、限频、冷却、取消和响应体限制。生产上游固定为 `kyfw.12306.cn`。自定义回放地址仅在单元测试构建中可用。
- `crates/provider/src/railway/wire.rs` 解析网页响应的站点、车次实例、实际乘车日、各席别价格和库存，并构建 RailOptimizer 区间样本。它不执行网络 I/O。字段异常或未知报价留在覆盖统计或待核实集合。
- `crates/provider/src/network.rs` 负责按相邻区间采集、合并站序和请求预算。`railopt-core` 不访问网络。
- Rust provider 的直接依赖为 RailOptimizer 核心和通用 Rust 库。Windows TUI 便携版使用 Ratatui 和 Crossterm，Node.js 仅用于兼容的旧版 React 前端。本项目的源码与构建命令无需 MCP 服务、外部铁路查询程序或转发服务。

## 发布边界

项目原创代码以 RailOptimizer contributors 署名，采用 [AGPL-3.0-only](../LICENSE)。源码包含多目标行程优化器、必经站搜索、快照模型、终端界面和合成示例，不包含本机缓存、社区 GTFS 原包或 Windows 可执行文件。HTTPS 连接和字段解码基于铁路12306一手观测重新实现。 [第三方声明](../THIRD_PARTY_NOTICES.md) · [一手协议记录](12306-protocol.md)

铁路12306公开查询页面用于旅客查询。接入的是网页服务，未确认第三方自动化的开放授权和接口稳定性。单独发布优化器源码不等于获得 12306 数据、接口、名称或标记的使用许可。公开仓库可使用当前的合成测试数据，终端版将实时 12306 和离线演示分别标注。涉及对外提供在线查询服务、再分发官网资源或扩大请求规模时，应先核对条款与授权。 [铁路12306 查询页](https://kyfw.12306.cn/otn/leftTicket/init) · [铁路12306 服务条款](https://kyfw.12306.cn/otn/regist/rule)

## 可复核验收

```sh
cargo tree --locked -p railopt-provider --depth 1
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

回放覆盖原生匿名连接、固定生产源、重定向停止、限流停止、跨日和余票字段解析。回放不会连到真实 12306。协议细节和便携版查询范围见 [12306 适配器](12306.md)。
