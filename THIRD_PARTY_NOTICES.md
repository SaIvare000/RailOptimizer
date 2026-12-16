# 第三方声明

RailOptimizer 原创代码使用 [AGPL-3.0-only](LICENSE)。下列第三方资源保留各自的许可和权利声明。

- 可选时刻表来自 [wensimehrp (Jeremy Gao) 的中国铁路 GTFS](https://github.com/wensimehrp/chinese-railway-gtfs)，上游声明使用 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)。车站坐标来自 [OpenStreetMap 贡献者](https://www.openstreetmap.org/copyright)。本仓库不附带该数据集。程序导入后会转换格式、修正电报码并跳过无效车次，见 [GTFS 说明](docs/GTFS.md)。

- Cargo 与 npm 通用依赖的版本分别由 `Cargo.lock` 和 `web/package-lock.json` 记录。分发二进制或前端构建产物时，按实际构建产物提供相关依赖的许可和声明。
- 算法背景参考文献见 [实现取舍](DECISIONS.md)。项目使用自己的时刻表快照模型、求解器和合成测试数据。
- 12306 适配器按官网公开查询行为重新实现。观测依据和字段说明见 [一手协议记录](docs/12306-protocol.md)。本源码包不内嵌官方网页脚本、实时响应、账号信息或官网车站表文件。

项目源码的发布不授予铁路12306 网页服务或数据的第三方使用权。 [铁路12306 服务条款](https://kyfw.12306.cn/otn/regist/rule)
