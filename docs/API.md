# RailOptimizer API v1

默认服务地址为 `http://127.0.0.1:8080`。JSON 请求应使用 `Content-Type: application/json`，请求上限 32 KiB。可直接提交 `fixtures/query.json`。可导入 [OpenAPI 3.1 定义](openapi.json)。

| 方法 | 路径 | 成功响应 |
|---|---|---|
| GET | `/health` | 200，快照版本、来源、模拟标记、数据源状态、模拟示例和导入快照建议查询 |
| GET | `/v1/stations?q=广州` | 200，`[{id,name,city,code?,kind}]`，城市标识形如 `city:guangzhou` |
| POST | `/v1/search` | 200，`{job_id,result}`，等待搜索完成 |
| POST | `/v1/jobs` | 202，`{job_id}` |
| GET | `/v1/jobs/{id}/events` | 200，SSE，每条 `data` 是含 `stage` 的 JSON |
| GET | `/v1/jobs/{id}` | 200，`{job_id,result}` |
| DELETE | `/v1/jobs/{id}` | 200，`{job_id,cancellation_requested:true}`，协作取消 |
| POST | `/v1/rerank` | 200，`{scope,snapshot,as_of,itineraries}`，范围为 `cached_verified_only` |

## 搜索请求

| 字段 | 类型 | 默认或范围 |
|---|---|---|
| `from`, `to` | string | 必填，按站点 ID 或城市 ID，不得重叠 |
| `depart_from`, `depart_to`, `arrive_from`, `arrive_to` | integer | 必填或由调用方生成。Unix epoch 分钟，时间窗含边界，跨度最多七天 |
| `people` | integer | 1，范围 1–99 |
| `max_price_fen` | integer 或 null | null，同行总价，单位分 |
| `max_transfers` | integer | 1，范围 0–6 |
| `max_segments` | integer | 3，范围 1–12 |
| `min_transfer` | integer | 15，范围 0–1440 分钟 |
| `train_kinds`, `seat_classes` | string[] | 空表示不限，席别示例 `business`, `first`, `second`, `sleeper`, `standing` |
| `allow_standing`, `allow_cross_station` | boolean | false |
| `deadline_ms` | integer | 5000，范围 1–30000 |
| `budget_requests` | integer | 24，范围 0–1000，按日期和区间的请求批次 |
| `mode` | enum | `deep`，也支持 `fast` |
| `preferences.weights` | number[10] | 非负，每项 0–1000，全零采用默认权重 |
| `preferences.seat_rank` | object<string,integer> | 越低越舒适，范围 0–1000，未知席别默认 3 |
| `preferences.max_downgrade_minutes` | integer 或 null | null，范围 0–10080 |
| `preferences.preferred_departure` | integer 或 null | null，Unix epoch 分钟 |
| `preferences.seat_position` | string 或 null | null，仅作购票偏好 |

API 的时间戳分为两类。车次时刻和查询窗口采用 Unix epoch **分钟**，快照观测时间、过期时间及 `coverage.as_of` 使用 Unix epoch **秒**。每段对外展示的出发与到达为带 `+08:00` 的 RFC3339 字符串。

## 响应

`result` 包括 `itineraries`（快照已验证）、`pending`（含未知或过期）、`coverage`、`termination`、`stats`。行程包含 `objectives`、`legs`、`status`、`total_price_fen`、`score`。每段价格是乘客总计，未知总价用 null。已过期原始库存保留用于展示来源和观测语义，只有新鲜报价可作为可行证据。

目标向量依次为用时、总价、换车、购票段、累计席别不效用、无座分钟、换乘缓冲惩罚、潜在换座、相对最早出发时刻的到达延迟、出发偏好偏差。待核实行程的向量使用乐观下界，`total_price_fen` 保留真实缺失状态。

`coverage` 提供已验证或待核实候选计数、仍有可能影响 Pareto 的机会数、`pareto_certified`、`weighted_certified`、快照来源和观测时刻。证书仅相对于本次查询和导入时刻表。重排请求只接收 `{job_id,weights}`，因此不会把旧证书迁移到新权重。

结束状态包括 `complete`、`snapshot_incomplete`、`source_unavailable`、`request_budget`、`timeout`、`cancelled` 和 `fast_limit`。SSE 阶段包括 `queued`、`computing`、`verifying`、`done`、`error`。客户端接收终态后读取结果。快照中明确不可用的区间计入 `stats.unavailable_edges`。

失败返回 `{code,message}`。常见状态为 400（字段或约束无效）、404（任务不存在或过期）、409（任务未完成或报价已过期）、429（计算任务已满）和 500（内部失败）。服务保留最多 64 个近期任务，最长 10 分钟，同时最多运行 4 个查询。

真实数据源状态见 [12306 只读适配器](12306.md)。
