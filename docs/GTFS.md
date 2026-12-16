# RailOptimizer 本地 GTFS 时刻表

当前便携包包含从 [2026-11-24 的社区 GTFS](https://github.com/wensimehrp/chinese-railway-gtfs/releases/tag/gtfs-20261124-112841) 导入并校验的 `timetable-v1.json`。原数据由 wensimehrp（Jeremy Gao）发布，所声明的许可为 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。转换保留 3,250 个车站的电报码、站名和经纬度，以及 11,393 个车次模板的停站顺序、到发时刻和开行日期。修正徐州东电报码末尾的斜线，剔除 176 个无效模板。演示模式按示例站点匹配同一来源的坐标。

示意图北向上，按经纬度连接各段起终点。能匹配时刻表停站顺序时也连接沿途停站。未使用线路几何，图中距离不代表铁路里程。坐标不参与搜索。旧缓存没有坐标时，仅在来源、版本及车站表一致时读取随包坐标，不改写旧缓存。

## 更新

进入实时模式后，查询页底部显示本地版本，后台从 GitHub 检查最新发行版。看到新版后按 `F7` 下载。更新期间仍可查询，已打开的结果沿用原时刻表，返回查询页后新查询使用新版。演示模式不会启动检查。`F4` 刷新站名，`F5` 查询行程。

程序先从 GitHub 下载。连接失败、超时或下载中断时，自动改用第三方 GH-Proxy。遇到 403 或 429 会停止。文件大小和 SHA-256 必须与 GitHub API 提供的发行信息一致，且时刻表必须通过解析和版本检查，才会替换缓存。若无法取得 GitHub 发行信息，可以稍后按 `F7` 重试或手动导入。

### 手动导入

在社区仓库的 Releases 下载新的 `output_gtfs.zip`，在终端运行以下命令后重新打开程序。导入先校验，在成功后替换本地缓存。

```powershell
./RailOptimizer.exe --import-gtfs output_gtfs.zip
./RailOptimizer.exe --timetable-info
```

Windows 默认缓存 `%LOCALAPPDATA%\RailOpt\timetable-v1.json`；Linux 使用 `$XDG_DATA_HOME/RailOpt/timetable-v1.json`，未设置时使用 `~/.local/share/RailOpt/timetable-v1.json`。可用 `RAILOPT_TIMETABLE` 指定缓存文件。发行包内的同目录快照会在本地没有缓存时安装。日期范围来自数据开行日，时刻表发布方的未来计划可能发生调整。

## 查询与核验

必经站可以留空，以实际到发和换乘时间进行最多 N 次同站换车的分轮搜索。`F6` 切换核验优先目标。最快时间候选由到达轮次产生，同时保留偏好较少购票段或较短乘坐时间的候选。价格未知时只能安排核验优先级。最终最低价和综合排名只在已核实候选范围内比较，未确认的路线标为待核实。

实时核验只查询选中路线的购票起讫站对和实际乘车日，同组共享查询结果，每次搜索至多 12 组。终端在同一会话中可复用最近 30 秒内查到的有效报价，保留原查询时间和到期时间。原有 12306 会话限频、冷却和取消机制继续生效。席别库存无法由时刻表推出。

## 离线性能复现

```sh
cargo run --locked --release -p railopt-journey --example timetable_bench -- target/timetable-v1.json 2026-12-10
```
