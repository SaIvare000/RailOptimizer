# Windows 必经站版

关闭旧窗口后双击解压出的 `RailOptimizer.exe`。在「必经站」区按实际乘车顺序添加最多四站，再点击「优化行程」。交换起终点会同时反转必经站顺序。

必经站表示列车确有停靠记录。各站可由同一趟车依序停靠，购票段数、换车次数仍独立受限。实时模式按用户输入的起终点和必经站查询。程序优先查询相邻区间，并在预算内核实跨区间票价和停站信息。出发日与必要的次日区间合计最多查询 12 组，采集时限 18 秒。候选覆盖、站序冲突、例外及查询预算可在页面展开查看。时刻和席别报价不足时，结果只覆盖已核实的资料，界面保留待核实方案的区别。

「用示例体验」会运行固定的模拟线路广州 → 衡阳东 → 长沙南 → 武汉，可在没有 12306 联通时检查必经站约束和排序。

## 构建与验证

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo zigbuild --locked --release --target x86_64-pc-windows-gnu -p railopt-api --features portable
cargo run --locked -p railopt-api --features portable -- --no-open
```

浏览器测试入口为 `scripts/waypoint-smoke.py`，用 `RAILOPT_URL` 指定启动时打印的本机地址。已完成 Linux Chromium 冒烟、19 项 Rust 测试及 Windows x64 交叉编译。实际 Windows 双击与真实 12306 余票返回未实测。
