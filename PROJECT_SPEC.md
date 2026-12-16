# RailOptimizer — 项目规格 v1.0

## 目标
开发面向中国铁路的只读、高性能、多目标出行优化器。输入城市/车站、日期、出发/到达时间窗、人数、预算、席别和偏好；输出可解释的直达、中转、同车分段与混合席别方案。全中文 Web UI，桌面和手机适配。本版不使用 AI、不登录、不抢票、不自动下单、不绕过访问限制。购票由用户在官方渠道自行完成。

## 功能与语义
- 硬约束：出发/到达时间窗（北京时间，跨日）、最高总价、最多换车/购票段数、最短换乘时间、允许车种/席别、是否允许无座/跨站换乘、同行人数。默认 1 人、最多 1 次换车、禁止无座及跨站；均可修改。
- 软偏好：总旅程时间、到达时间、价格、席别舒适度、换乘次数、换座次数、无座时间、换乘余量。硬约束永远优先。允许指定席别排序及最大可接受降级时长。靠窗/靠过道等具体座位位置不可由公开余票证明，标记为购票偏好而非保证。
- 同城多站选择；跨站仅在有可信交通时间数据且明确启用时允许，计入时间和费用。车站同名不合并；车次跨午夜、运营日、临时停运单独处理。
- 输出每段车次/运营日/起讫站/当地日期时间/席别/人数/票价/库存状态/查询时间、换乘缓冲、总价和总时间；票价未知不能宣称最便宜或满足预算。分别标注已查询可行、未知、不可行、过期。库存只是查询快照，不保证购票成功或多人相邻。
- 展示最快、最低价、舒适优先、综合最优及非支配备选；支持本地调整权重后立即重排缓存结果；改硬约束须重新验证覆盖范围。

## 系统边界与数据
核心 Rust workspace：railopt-core（纯算法）、railopt-data（快照/索引）、railopt-provider（只读适配器）、railopt-api（Axum/Tokio）、railopt-bench；Web React+TS；SQLite 持久化、内存紧凑索引。先使用 fixture provider，随后验证公开接口实际可用性、访问条款、许可与频率限制；不得假设存在官方开放 API。不得绕过验证码、访问限制、使用账户凭证或代理轮换。遇 403/429 退避并停止相关查询；不可用时明确离线/未知，不编造库存。仅缓存必要公开数据，不收集乘客身份。

数据模型：Station{id,city_id,name,code}; Trip{trip_id,service_date,train_no,stops[]}; Stop{station_id,seq,arr_abs,dep_abs}; OfferKey{trip_id,service_date,board_seq,alight_seq,seat_class}; Offer{key,available_count_or_status,price_fen,observed_at,expires_at,source}; Transfer{from,to,min_duration,cost,source}; Query{constraints,preferences,deadline,budget_requests}; Result{itineraries,coverage,termination,stats}. 价格整数分、时间整数分钟或秒；未知值显式表示。运营日不等于每段出发日。时刻表版本不可混用。数据适配器支持 snapshot 导入、合成数据、回放；真实数据必须注明来源和时间。

## API
POST /v1/search：约束、偏好、模式；返回结果、耗时、库存查询统计、覆盖与最优性状态。可选 SSE 渐进返回，用户可取消；GET /v1/stations?q=；GET /health；POST /v1/rerank（缓存解集+权重，明确范围）。输入校验、错误码、超时、日志脱敏。禁止任何订单接口。

## 验收
见 ALGORITHM.md 和 BENCHMARK.md。提供可执行 CLI、可复现测试、中文 README、示例配置、Docker 或本地启动说明。生产数据不可用不是算法测试失败，但不得以模拟结果宣称真实查询成功。首版交付必须可离线运行完整流程，并报告实际实时适配器状态。
