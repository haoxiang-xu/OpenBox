# 长期路线与迁移账本

不设整库截止日期，不与 PuPu 0.2.1 绑发。一次只把一个有价值的模块或纵向路径做完整。
保持 Python 可独立交付；Rust 逐步积累自己的行为证据，而不是随意冻结 Python 开发。

项目名称：**OpenBox**。第一步整体盘点、整理和独立建仓已形成基线。
2026-10-30 已选 OpenTUI 独立前端 + Rust 后端，见 [接入与验收设计](tui-integration.md)；现有 Ratatui 仅保留旧实验台证据。
平台方向见 [多 harness / Box 环境架构](platform-architecture.md)。下面 M1–M7 是**原生 harness 迁移线**，不是所有外部 harness 的实施前提。

整个工程的交付顺序与大检查点见 [C1–C7 Capstone / Checkpoint 计划](engineering-milestones.md)。
平台先行路线为 C1 → C2 → C3 → C6 → C7；原生 C4 → C5 可独立推进，Builder 可先交付外部 harness Box。
本表保留模块迁移粒度；两份编号是同一工程的不同视角，不重复计算完成度。

| 阶段 | 可检查的结果 | 当前状态 | 通过条件 |
| --- | --- | --- | --- |
| M0 | 核心盘点、架构总图、复用清单、本地 TUI 实验台 | INCEPTION：本轮交付 | 编译、按键流、审批允许/拒绝、headless 和终端恢复验证；不计算为 Python parity |
| M1 | 第一个真实模块：运行领域类型 + 受限 effects/state transition | [VERIFIED（本地）](evidence/native-cp41.md#m1-本地验收) | 固定 Python 样例；Rust 结果/错误对照；ID、完成/等待/失败语义明确 |
| M2 | 最小真实纵向循环：genai 模型 adapter → 工具审批 → 工具结果 → 完成 | [VERIFIED（macOS arm64）](evidence/native-m2-tui.md) | 接入 TUI；脚本 provider 与至少一个真实 provider 各自验证；预算/取消可观察 |
| M3 | 纯上下文算法：预算、合法后缀、trim、原文引用 | [VERIFIED（离线）](evidence/native-m3.md) | 与 Python golden/fuzz 样例一致；性能测量；不迁移旧 DB |
| M4 | Journal、回执、交互与恢复；再接 summary/Memory | NOT_STARTED | 崩溃点矩阵、重复/外来响应、证据回查；真实多轮摘要质量另评 |
| M5 | 外部监听入口的一种真实来源 | NOT_STARTED | 过滤/去重/有界排队、重连与游标政策；触发与工具权限分离；缺事件可见 |
| M6 | 子 Agent、后台 Jobs、MCP/skills、工作流等逐项扩展 | NOT_STARTED | 每项单独 conformance、取消/恢复/范围测试；不要求一批全做完 |
| M7 | Python 桥接、宿主接入与选择性替换 | NOT_STARTED | 严格 wire、产物配对、版本协商与端到端验证；按模块切换与回退 |
| Later | 实际隔离执行后端与分发 | DESIGN_PENDING | Box 定义/实际保证从早期合同明确；具体容器/VM 等机制另选、另测，host-process 不算沙箱 |

M1 以有界文本 Tool 验证共享执行语义。M3 适合尽早单独验证纯算法，但不因已有 Python 优化就
假定 Rust 自带额外性能收益。每次切片都测；模型延迟、网络和存储不一定因换语言而减少。

2026-10-25 已确认 rust-genai（模型协议）、models.dev（目录数据源）和官方 rmcp（MCP 协议），见
[ADR-0003](decisions/0003-rust-genai-model-access.md)、[ADR-0004](decisions/0004-model-catalog-and-mcp.md)。
模型闭环已完成首个本地模型实测。目录解析/快照、MCP client/server 各有独立验收，M6 为 NOT_STARTED。

架构重整见 [ADR-0002](decisions/0002-shared-execution-core.md)：共享准入/权限/效果/结算，普通 Callable
不强制创建 Agent Run。M1 由同一个本地执行核心接纳两种入口。
M2 可明确为不承诺 restart 的受控实验；若真实写工具对外承诺恢复，最小 intent/receipt/Unknown
记录和提交屏障须与它一起实现，不能等完整 M4 Memory/Jobs。Listener 的接纳/消费双游标、
child 等待的资源规则随相应 adapter 接入验证，M0 scripted 场景不代替生产证据。

## 每次复刻的工作单

另设三个独立验收入口，不把“原生 Rust 重写完成”作为前置：

- **TUI/Host 接口**：先用离线 Rust 确定性 adapter 验证 T01–T08，覆盖真实前后端产物配对和 PTY，再接真实原生模块。不得把 fixture 结果计为模型/harness 兼容。
- **外部 harness**：先选一个有明确协议的固定版本配对，验证 session/工具/审批/取消/恢复与能力缺口；不套原生 Agent loop。环境封装与该 harness 会话支持分别计完成度。
- **Box 环境**：早期明确 template/instance、资源、凭据引用和存储生命周期；实际语言运行时/MCP/Skills 配对与隔离 backend 分别验收。初期无隔离模式必须明确展示，安全要求不足时拒绝。

原生路径先用 headless 完成离线合同和真实模型闭环，再由 UI 验收实际前后端配对。外部 harness 实际模型事件、
summary 连续压缩与续做各自留真实模型证据。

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
