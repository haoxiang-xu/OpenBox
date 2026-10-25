# 长期路线与迁移账本

不设整库截止日期，不与 PuPu 0.2.1 绑发。一次只把一个有价值的模块或纵向路径做完整。
保持 Python 可独立交付；Rust 逐步积累自己的行为证据，而不是随意冻结 Python 开发。

项目名称：**OpenBox**。第一步范围为整体盘点、整理和独立建仓；本轮在此收口。
附带的 TUI 是实验雏形，后续是否扩展、先复刻哪个真实组件，在下一次实施时再按盘点决定。

| 阶段 | 可检查的结果 | 当前状态 | 通过条件 |
| --- | --- | --- | --- |
| M0 | 核心盘点、架构总图、复用清单、本地 TUI 实验台 | INCEPTION：本轮交付 | 编译、按键流、审批允许/拒绝、headless 和终端恢复验证；不计算为 Python parity |
| M1 | 第一个真实模块：运行领域类型 + 受限 effects/state transition | NOT_STARTED | 固定 Python 样例；Rust 结果/错误对照；ID、完成/等待/失败语义明确 |
| M2 | 最小真实纵向循环：genai 模型 adapter → 工具审批 → 工具结果 → 完成 | NOT_STARTED | 接入 TUI；脚本 provider 与至少一个真实 provider 各自验证；预算/取消可观察 |
| M3 | 纯上下文算法：预算、合法后缀、trim、原文引用 | NOT_STARTED | 与 Python golden/fuzz 样例一致；性能测量；不迁移旧 DB |
| M4 | Journal、回执、交互与恢复；再接 summary/Memory | NOT_STARTED | 崩溃点矩阵、重复/外来响应、证据回查；真实多轮摘要质量另评 |
| M5 | 外部监听入口的一种真实来源 | NOT_STARTED | 过滤/去重/有界排队、重连与游标政策；触发与工具权限分离；缺事件可见 |
| M6 | 子 Agent、后台 Jobs、MCP/skills、工作流等逐项扩展 | NOT_STARTED | 每项单独 conformance、取消/恢复/范围测试；不要求一批全做完 |
| M7 | Python 桥接、宿主接入与选择性替换 | NOT_STARTED | 严格 wire、产物配对、版本协商与端到端验证；按模块切换与回退 |
| Later | 沙箱与分发优化 | DESIGN_PENDING | 明确威胁模型和实际隔离机制，再选择 OS/WASI/容器方案 |

M1 的范围可在下一次动工前缩小。M3 适合尽早单独验证纯算法，但不因已有 Python 优化就
假定 Rust 自带额外性能收益。每次切片都测；模型延迟、网络和存储不一定因换语言而减少。

2026-10-25 已确认 rust-genai（模型协议）、models.dev（目录数据源）和官方 rmcp（MCP 协议），见
[ADR-0003](decisions/0003-rust-genai-model-access.md)、[ADR-0004](decisions/0004-model-catalog-and-mcp.md)。
目录解析/快照、MCP client/server 与模型闭环分别留验证证据；选型不启动新阶段，M2/M6 仍为 NOT_STARTED。

架构重整见 [ADR-0002](decisions/0002-shared-execution-core.md)：共享准入/权限/效果/结算，普通 Callable
不强制创建 Agent Run。上述阶段仍未开工，本次只细化设计，不调整版本范围。
M2 可明确为不承诺 restart 的受控实验；若真实写工具对外承诺恢复，最小 intent/receipt/Unknown
记录和提交屏障须与它一起实现，不能等完整 M4 Memory/Jobs。Listener 的接纳/消费双游标、
child 等待的资源规则随相应 adapter 接入验证，M0 scripted 场景不代替生产证据。

## 每次复刻的工作单

```text
Module ID / Python pinned commit:
Preserved behavior / intentional changes / deferred behavior:
Small Rust interface / adapters:
Reuse choice (crate/fork/source) + immutable version + update plan:
BC / SEQ / acceptance cases:
Python fixtures + independent Rust consumer:
Positive / negative / repeat / cancel / resume / restart results:
TUI/headless evidence / actual provider evidence where applicable:
Performance / memory / binary/dependency cost:
Status: NOT_STARTED | IN_PROGRESS | VERIFIED | INTEGRATED
```

VERIFIED 要求行为证据；INTEGRATED 还要求实际调用方接入。文档、demo 和单元测试通过
不能单独把生产模块记成迁移完成。

## 持续推进的方法

- 维护此账本和 `docs/decisions/`，记录每个语义改变；长时间停顿后可以直接续上。
- 对照样例固定 Python 版本；基线上游变更时记录差异，不自动覆盖旧样例。
- 先完成一个纵向路径再扩张抽象。重构可以不同实现，但差异不能无声通过。
- 出现真实兼容需求后再实现 Protobuf/PyO3，不提前让 wire schema 决定领域模型。
- 主动观察响应和被动 Tool 调用共用结果、delta、审批与恢复规则；普通工具不强制启动新 Agent。
  Python SDK/Protobuf 是后续接入层，不能替代这两种能力模式的定义。
