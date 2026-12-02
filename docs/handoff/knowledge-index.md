# OpenBox 知识与数据地图

本页索引现有资料。研究结论的日期、上游固定 revision、实际实现锁文件与当前验收分别
保留。技术选型已由用户确认的部分沿用，新增边界再补定向研究。

## 项目内的设计

| 主题 | 入口 | 用途 |
| --- | --- | --- |
| 产品与平台总图 | [platform-architecture.md](../platform-architecture.md)、[Mermaid](../platform-architecture.mmd)、[SVG](../platform-architecture.svg) | PuPu、Box Host、原生/外部 Harness、环境与 Builder |
| 原生核心总图 | [architecture.md](../architecture.md)、[Mermaid](../architecture.mmd)、[SVG](../architecture.svg)、[详细图](../architecture-detail.svg) | Callable/Observer、按需 AgentRuntime、执行/证据/结算 |
| 整库盘点 | [core-inventory.md](../core-inventory.md)、[机器清单](../evidence/python-inventory.json) | 20 个模块、固定 Python 目录和待保留行为 |
| Capstone 与合同 | [engineering-milestones.md](../engineering-milestones.md)、[contracts.md](../contracts.md)、[roadmap.md](../roadmap.md) | C/CP/M、BC/SEQ/AC 与状态 |
| 库复用 | [reuse.md](../reuse.md)、[ADR 0003](../decisions/0003-rust-genai-model-access.md)、[ADR 0004](../decisions/0004-model-catalog-and-mcp.md) | genai/models.dev/rmcp 的分工及候选库 |
| 核心设计决定 | [ADR 0002](../decisions/0002-shared-execution-core.md) | 共享准入/执行/结算，普通 Tool 与子 Agent |
| TUI | [tui-integration.md](../tui-integration.md)、[ADR 0005](../decisions/0005-opentui-and-box-platform.md) | 前后端边界、组件复用、控制与终端验收 |
| 已验原生代码 | [Execution](../../crates/openbox-execution/src/lib.rs)、[NativeModel](../../crates/openbox-native/src/lib.rs)、[Context](../../crates/openbox-context/src/lib.rs) | 当前 Rust API 正常入口 |
| M1 证据 | [native-cp41](../evidence/native-cp41.md) | 固定 Python、授权审批/取消/回执 |
| M2 证据 | [headless](../evidence/native-m2.md)、[OpenTUI](../evidence/native-m2-tui.md) | 真实模型与工具、终端配对、已记录失败样例 |
| M3 证据 | [native-m3](../evidence/native-m3.md) | Trim、tool 配对、原文、基准口径 |
| 独立验收 | [m1-m3-acceptance](../evidence/m1-m3-acceptance.md) | 五类 P2 修复、36 项测试和读取峰值内存缺口 |

## 中央研究的规范位置

本机目录为
`/Users/red/Desktop/GITRepo/central-workspace/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/`。
GitHub 入口是
[central-workspace 研究目录](https://github.com/haoxiang-xu/central-workspace/tree/main/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses)。
该仓库是私有知识库。便携交接包只包含与本项目相关的研究和选择记录。

从研究目录依次阅读：

| 文件 / 目录 | 解决的问题 |
| --- | --- |
| `README.md`、`methodology.md` | 研究范围、阅读深度、局限 |
| `lessons.md`、`rust-failure-modes.md` | 18 条通用经验与 Rust 特有失败模式 |
| `verification-scenarios.md` | 把经验变成可验证负例 |
| `audit-notes.md` | 独立抽查修正的误读，初稿/最终 patch/revert 的区别 |
| `repos/{codex,goose,zed,forge,rig,jcode,ironclaw,zeroclaw}.md` | 八仓架构、案例族、设计取舍和回归线索 |
| `data/catalog.json` | 仓库与固定架构 commit |
| `data/case-index.json`、`data/lessons.json` | CASE → 来源/AH 经验/报告锚点 |
| `data/source-registry.json`、`data/sources/*.jsonl` | 稳定来源 ID 与读取状态 |
| `data/*-manifest.json`、各仓 ledger | 每个候选的实际阅读深度和 revision |
| `data/coverage.csv`、`data/validation.json` | 索引与覆盖统计 |
| `maintenance.md`、`data/README.md` | 避免重复研究、更新新 head/讨论/最终 diff 的方法 |

首轮研究日期为 2026-10-23。已登记 2,375 个正式候选、534 个标题筛选、
含 related-only 的 2,413 个稳定来源、303 个案例族。正文全文 865、节选 976，
补丁来源 226、测试源码来源 152，这些范围有重叠。每仓候选上限 300。
没有运行上游测试、真实模型或性能基准。

| 仓库 | 正式候选 | 正文全文 / 节选 | 补丁 / 测试来源 | 案例族 |
| --- | ---: | ---: | ---: | ---: |
| Codex | 300 | 74 / 156 | 36 / 29 | 42 |
| Goose | 275 | 219 / 0 | 32 / 18 | 37 |
| Zed | 300 | 49 / 116 | 40 / 25 | 40 |
| ForgeCode | 300 | 228 / 0 | 42 / 29 | 41 |
| Rig | 300 | 74 / 180 | 26 / 15 | 30 |
| JCode | 300 | 48 / 159 | 18 / 12 | 32 |
| IronClaw | 300 | 112 / 158 | 18 / 14 | 40 |
| ZeroClaw | 300 | 61 / 207 | 14 / 10 | 41 |

资料 `validation.json` 证明索引/链接与版本绑定完整性。上游代码行为是否通过依赖
具体运行证据。280 条来源只保留研究日期精度，未读的后续 revision 和讨论继续登记缺口。
稳定来源键形如 `gh:<repository_id>#<number>`，issue 与 PR 共用编号空间。

## 选型与维护专题

- `model-access-2026-10-25.md` 核对模型接入库及维护团队，区分个人大厂履历、公司支持、
  实际贡献集中度和长期维护承诺。
- `component-reuse-2026-10-25/` 分别研究主动监听、工具执行、持久化、上下文压缩，
  含来源版本与维护风险。较早候选表由后续独立采纳记录补充。
- `updates/2026-10-30-opentui-box-boundaries.md` 是 OpenTUI 和多 Harness/Box 方向的采纳。
  `tui-selection.md` 是选择前比较记录。
- `central-workspace/data/projects/haoxiang-xu--OpenBox/decisions/` 的两条采纳引用记录
  rust-genai、models.dev 与官方 rmcp。其 NOT_STARTED 属当时状态，当前实现以本项目为准。

重点经验包括 Future 的构造/poll/spawn/join 与 Drop，guard 生命周期，
`select!` 的方法级取消安全，阻塞任务超时后的真实回收，bounded channel 的丢失/背压，
notify 缺口与补扫，SQLite 事务/CAS/checkpoint，以及 provider 原生字段与工具配对。
CancellationToken、channel 或 RPC 成功均不能替代最终效果回执。

## PuPu 插件 API

中央 `plugin-contracts-2026-10-29/` 保存 84 项来源、60 个筛选 PR、14 个定向深读 PR，
其中 11 merged、3 unmerged。10 个阅读实现/提案及测试源码，实际测试执行为零。
该专题不并入首轮八仓统计。

- `pupu-current.md` 固定 PuPu `50ddb4b…`，追踪 React → preload → Electron →
  HTTP → Flask → Unchain，以及 RuntimeEvent v4/SSE/IPC。
- `codex.md`、`comparators.md` 比较 Codex app-server、VS Code public SDK、
  Zed WIT/ABI、ACP 与 MCP，保留协议时代与能力差异。
- `contract-direction.md` 给出 package、Host API、execution、worker/view、
  external protocol 分层和 schema、权限、取消、错误、Unknown、配额建议。
- `sources*.json`、`pupu-current-sources.json` 和 `validation.json` 保存可追溯来源。

2026-12-01 本次读取的 GitHub 工单均为 open：

| 工单 | 当前已记结果 | 剩余合同 |
| --- | --- | --- |
| [#426](https://github.com/haoxiang-xu/PuPu/issues/426) | 最小安装包探针通过；worker → Host 真调用、取消与丢回复查询有固定证据 | 完整 production 组合、可信包身份、各执行模式、冷恢复和更多故障项仍分开验收 |
| [#429](https://github.com/haoxiang-xu/PuPu/issues/429) | DESIGN_READY / IMPLEMENTATION_NOT_STARTED | Host method registry、broker admission、生产存储/Workspace/CAS、其他 Host methods 与完整配对 |

精确 ticket 快照在交接包 `references/pupu-426.json`、`pupu-429.json`。
#426 负责共同 profile/schema/身份/生命周期，#429 负责方法注册与 broker。
#427 的可信安装身份、#430 worker、#431 AI/chat、#432 UI、#434 SDK、#435 升级、
#436 权限 UX、#437 mini app、#439/#442 导出各有原作用域。
用户之前 HOLD 的压缩 UI/相关选择器安排继续保留，接手不自行扩成新增 UI 需求。

## 外部 Harness 与 Builder 的已对齐原则

- Codex、Claude 使用原版 adapter/CLI/SDK 的固定组合，按需安装，校验平台/摘要/来源。
  对安装、账号认证、产品分发资格分别验收。候选注册不等于产品已支持。
- ACL、OS 沙箱、CLI permission mode、一次性审批分别表达。Plan 模式不能证明文件只读。
  权限收紧时停止接纳，取消并确认后代清理与结果对账，再以新运行建立有效权限。
- 两种 ACP 可以证明跨引擎。原生 App Server 通过同一 Host interface 做差分探针，
  用于验证原生审批/取消/权限投影，长期产品 adapter 由具体用户能力缺口决定。
- Gemini、Antigravity 等曾列为后续候选，OpenCode 可用于会话/MCP 隔离反例。
  这些是讨论候选，接手若选择实施需重新核对维护、许可、分发、登录和权限。
- 引擎自动升级以实际可执行组合为单位。离线、真实调用和订阅认证资格分别留证；
  运行中的会话 pin 组合和可写状态。签名、防重放、撤回与回退均有独立验收。
- Builder 的目标节点是通用 Box Call，引用已发布 revision，沿用输入输出映射、
  Test Run 和运行记录。Host 承接问答、审批、取消、查询和 Unknown。
  在另一台机器导入时重新绑定账号/SecretRef 并核对有效权限。

平台树 `docs/engineering-milestones.md` 的“引擎包自动验证、灰度与回退”和
“Agent Builder 接入”有完整细节，交接包保留它的现场副本。

## 实际测试与项目规则

原生测试和证据位于各 crate tests、`scripts/capture-m1-unchain.py`、
`scripts/capture-m3-unchain.py`、`apps/openbox-native-tui/test/terminal_roundtrip.py`。
默认先读记录和命令，执行编译/测试负载仍按本次用户授权处理。

PuPu/Unchain 运行验收须先读 central-workspace 的
`skills/GIT/PuPu/dev-verify-unchain-runtime/SKILL.md`。实际消费者的导入路径、
runtime manifest 和同一 retained wheel 才能支持运行 PASS。获准操作实例时再读同目录
`dev-run-instance/SKILL.md`。跨边界规则在 PuPu
`.claude/rules/cross-boundary-contract-gate.md`。
GitNexus graph-first、修改前 impact、UNKNOWN 补查与提交前完整变更分析继续适用。
这些资料均不扩大用户对本次运行、登录或发布的授权。
