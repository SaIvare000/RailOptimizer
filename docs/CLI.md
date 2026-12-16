# RailOptimizer 命令行

`search` 每次执行一个查询，向标准输出写入一行 UTF-8 JSON，随后退出。无需模拟按键、解析 ANSI 颜色或启动 API 服务。无参数启动仍进入交互界面。

## 先试一次

在解压后的 Windows 便携包目录执行。源码构建后，Windows 可执行文件位于 `target/release/railoptimizer.exe`，Linux 位于 `target/release/railoptimizer`。

```sh
./RailOptimizer.exe search --help
./RailOptimizer.exe search --demo --sort cheapest --limit 1
./RailOptimizer.exe search --demo --stdin
```

第三条命令从标准输入读取一个 JSON 对象，读到 EOF 后运行。工具调用方应写入数据后关闭输入流。以下请求会返回广州南至武汉的模拟方案，第一条总价为 36100 分。

```json
{"via":["衡阳东","长沙南"],"seats":["second"],"sort":"cheapest","limit":1}
```

## 三种模式

| 调用 | 数据来源 | 日期要求 |
| --- | --- | --- |
| `search --demo` | 内置合成样例，无网络 | 可省略日期、起终点，使用演示预设 |
| `search` | 仅本地 GTFS，票价和余票未知 | 完整行程时间窗须在时刻表覆盖范围内 |
| `search --live` | 本地规划，再由 12306 只读核验 | 出发日须在北京时间今天至第 14 天内，超出预售期的后续区间仍待核实 |

本地和实时模式都需要[安装时刻表](GTFS.md)。可运行 `./RailOptimizer.exe --timetable-info` 查看覆盖范围。程序首次使用时可从同目录快照安装缓存。`search` 不会检查更新或刷新站名。以下为命令格式示例，请将日期换成覆盖范围内的乘车日。

```sh
./RailOptimizer.exe search --from 深圳北 --to 防城港北 --date 2026-12-17 --sort fastest --limit 3
./RailOptimizer.exe search --live --from 北京南 --to 上海虹桥 --date 2026-12-17 --max-segments 1
```

## 供 AI 工具调用

建议调用方固定可执行文件和参数，标准输入只接受查询字段。避免将模型生成的文本拼进 shell 命令。以下 Node.js 示例只使用内置模块，可在便携包目录运行。

```js
import { spawnSync } from "node:child_process";

const request = { sort: "cheapest", limit: 1 };
const child = spawnSync("./RailOptimizer.exe", ["search", "--demo", "--stdin"], {
  input: JSON.stringify(request),
  encoding: "utf8",
  timeout: 30000
});
if (child.error) throw child.error;
const result = JSON.parse(child.stdout);
if (!result.ok) throw new Error(result.error.message);
console.log(result.mode, result.routes);
```

接入真实行程时把参数固定为 `["search", "--stdin"]`，提供 `from`、`to`、`date`。需要核验时由调用方显式增加 `--live`。标准输入不能开启联网。不同进程不共享内存缓存和会话，避免并发轮询。遇到访问受限时停止查询。

## 查询字段

命令行和 JSON 二选一。`--stdin` 可与模式开关搭配，不能混入其他查询选项。输入上限 64 KiB。命令行把下划线换成连字符，例如 `max_transfers` 对应 `--max-transfers`。

| JSON 字段 | 示例 | 规则 |
| --- | --- | --- |
| `from`、`to` | `"深圳北"`、`"FBZ"` | 精确站名或三字母电报码，使用当前时刻表中的车站 |
| `date` | `"2026-12-17"` | 北京时间，YYYY-MM-DD |
| `via` | `["广州南","南宁东"]` | 最多四站，按顺序经过，支持逗号分隔。空数组表示不指定必经站 |
| `people` | `2` | 1–99，默认 1 |
| `budget` | `"450.50"` | 所有乘客合计预算，**输入为元**，最多两位小数 |
| `max_transfers` | `2` | 0–6，默认 2，仅同站换乘 |
| `max_segments` | `5` | 1–12，默认 5，同车分票也占购票段 |
| `min_transfer` | `15` | 同站换乘下限，0–1440 分钟，默认 15 |
| `depart` | `"07:00-19:00"` | 默认 00:00–23:59 |
| `arrive` | `"+1 08:30"` | 最晚到达，默认当天 23:59，支持 +1 至 +5 |
| `seats` | `["二等座","first"]` | 支持中文或席别代码，也可用逗号分隔。默认不含无座 |
| `sort` | `"fastest"` | 默认 `overall` 综合，另有 `fastest` 最快、`cheapest` 最低价、`comfort` 舒适 |
| `limit` | `3` | 返回 1–20 条，默认 5。只限制输出条数，不改变核验预算 |

## 解读结果

1. 先读 `ok`。为 `false` 时读取 `error.code` 和 `error.message`。参数错误退出码为 2，时刻表加载、服务初始化或搜索错误为 1。查询正常返回退出码 0，找不到匹配方案时 `routes` 为空数组。
2. 检查 `mode` 和 `simulated`。演示中的 `verified` 只代表模拟报价。仅本地模式不核验库存、席别或预算，未知价格为 `null`，不可当成 0。
3. 查看 `termination` 和 `timetable`。因上游不可用、超时或预算耗尽而停止时，仍可能返回部分结果。报告中的 `requests` 为 HTTPS 请求数，`groups` 为核验区间组数，`failure` 为未核验说明或失败原因。演示的 `timetable` 为 `null`。
4. `total` 为截取前的候选数，`routes` 按已核实优先及所选目标排序。只有实时模式下状态为 `verified` 且各段报价仍有效时，才可描述为查询时有票。不能把空结果或 `unknown` 解释为售罄。

每条方案含 `status`、`duration_minutes`、`transfers`、`segments`、`total_price_fen` 和 `legs`。**所有返回金额均为分，已含同行人数**。每段含车次、站名、电报码、带时区的出发到达时间、席别、库存和核验状态。`observed_at`、`expires_at` 为 Unix 秒或 `null`。`transfer_buffer_minutes` 为扣除最短换乘要求后的剩余分钟数。`possible_seat_change` 标记同车分票可能需要换座。
