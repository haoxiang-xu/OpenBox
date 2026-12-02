# 核心逻辑盘点：先明确要保留什么

参考：Python `dev@d2aa98f54a9daa4862ba4cf529fe12406e380e34`，观测日期 2026-10-24 UTC。
[机器清单](evidence/python-inventory.json)记录文件、行数、顶层定义与位置；
[图查询证据](evidence/)记录概念查询和关键符号上下文。图发现存在上限，未命中不代表不存在。
下面是按职责整理后的迁移单元，不是对 Python 目录逐一生成同名 Rust crate。
源码路径均相对于固定版本的 [src/unchain/](https://github.com/haoxiang-xu/unchain/tree/d2aa98f54a9daa4862ba4cf529fe12406e380e34/src/unchain)。

## 一次任务如何流动

`Agent.run` → 调用配置 → 各模块配置 `AgentBuilder` → `PreparedAgent` → `KernelLoop`。
循环把上下文交给 provider，取得模型输出与工具调用，经过审批执行工具，将结果写回、
更新状态并继续。遇到等待则交回控制权，持久化后由后续响应恢复。

关键区分：**原始 journal、模型本轮视图、持久记忆、任务状态、provider wire 是不同的数据。**
不能用同一个可变消息列表承担全部职责，也不能把摘要当作原始证据。

## 模块与迁移清单

2026-12-01 已完成 M1–M3 的有限切片，完整模块核销见 [交接任务表](handoff/execution-plan.md)。本表保留固定 Python 的职责盘点，每个模块仍需按已验证的实际范围逐项登记。

| ID | 职责与 Python 来源 | 必须保留的规则 | Rust 整理方向与首个对照测试 |
| --- | --- | --- | --- |
| C01 | 公共 Agent / 装配：`agent/agent.py`, `builder.py`, `spec.py`, `modules/` | 配置与每次运行状态分开；run/resume 走同一套组装语义 | 小型 RunRequest / RunHandle 接口；两次调用不串状态 |
| C02 | 运行循环：`kernel/loop.py`, `state.py`, `run_preparation.py`, `run_outcomes.py` | 迭代上限、终态、等待状态与结果一致；观察轮次也消耗预算 | 明确状态机，IO 在外；完成、取消、超限、等待各有结果 |
| C03 | Hook 与效果：`kernel/harness.py`, `application.py`, `delta.py`, `capabilities/` | 有序 phase；状态修改经受控效果；持久屏障不能被晚到 hook 绕过 | typed effects；区分事件数据与 live handles；重放同样输入得到同样决定 |
| C04 | Provider：`providers/`、`kernel/model_io.py`、`schemas/` | 原生工具协议、流式文本、usage、上下文拒绝、未知结果不能混淆 | provider adapter；Golden wire 样例，不用统一文本吞掉原生字段 |
| C05 | 工具定义与执行：`tools/tool.py`, `toolkit.py`, `execution.py`, `models.py` | 参数 schema、工具身份、审批、并行结果和调用 ID 对应 | ToolSpec 与工具执行分离；两个并行调用结果不串号 |
| C06 | 工具发现 / 技能 / MCP：`tools/catalog.py`, `discovery.py`, `skills/`, `toolkits/` | 延迟加载、许可范围、工具名冲突、MCP 生命周期 | 优先复用协议 SDK；工具注册不等于工具获得执行授权 |
| C07 | 原始 journal 与工具回执：`journal/`、`kernel/run_ledger.py` | generation/attempt/operation/receipt 身份、序列和原始来源；拒绝外来回执 | 先定义领域类型；重复响应、错 generation、缺失回执有负向样例 |
| C08 | 持久化 / 执行所有权：`persistence/`, `execution.py`, `durability.py` | 事务、lease、CAS、删除 tombstone、恢复与效果去重 | 存储 adapter 隔离；崩溃点矩阵，不能因换 Rust 自动复用旧 DB |
| C09 | 上下文编译与预算：`context/compiler.py`, `coordinator.py`, `budget.py`, `suffix_cost.py` | canonical source → view；当前轮次/指令固定，工具链不拆；固定开销计一次 | 很适合早期纯函数对照；Unicode、图像/PDF、预算边界逐个验证 |
| C10 | 压缩与证据回查：`context/compression.py`, `artifacts.py` | trim 零模型；summary 明确额外请求；原文可恢复，引用/摘要/完整证据区分 | 保留 strict schema、短引用映射、原始结果分页；语义质量另评估 |
| C11 | Memory：`memory/manager.py`, `runtime.py`, `curator/`, `toolkit/`, `qdrant.py` | session、长期事实、候选/审核与来源隔离；记忆不能替代执行状态 | 短期上下文与长期存储解耦；先读路径，再引入模型写入/治理 |
| C12 | 人类交互：`interaction/requests.py`, `runtime.py`, `durable.py`, `resume.py` | request/receipt 身份、审批冻结、拒绝、重复提交、冷恢复 | 一次待办只有一次被接纳的响应；拒绝后不执行工具 |
| C13 | 后台 Jobs：`jobs/process.py`, `store.py`, `models.py`, `_worker.py` | 稳定 job ID、环境身份、worker claim、日志 cursor、outcome_unknown | 与记忆分离；宿主重启后重新附着，未知结果不当作失败重跑 |
| C14 | Retry：`retry/`、`providers/request_lease.py`, `turn_ownership.py` | 可重试失败与不确定已发送结果分开；取消可传播 | 退避可复用；重试许可由领域逻辑决定，不让通用 middleware 盲重发 |
| C15 | Subagent：`subagents/executor.py`, `communication.py`, `runtime_tools.py` | 父子身份、上下文传播、兄弟取消、消息和资源范围隔离 | 同一个运行核心；先串行委派再并行，避免另造一套 run loop |
| C16 | 工作流/Graph 支持：`context/graph_harness.py`, `graph_checkpoint.py`, `agent/modules/graph_step_*` | step/branch 绑定、bootstrap/resume/checkpoint 一致 | 共享执行核心；完整 Builder/Skeleton 定义还涉及 PuPu/其他分支，不能仅据此声称整套工作流已盘完 |
| C17 | Character / Policies：`character/`, `agent/modules/policies.py` | persona 状态与决策、主动/延迟/忽略模式、日程条件 | 保留策略为可替换模块；character 的 schedule 条件不是外部监听服务 |
| C18 | Workspace / 输入 / 产物：`workspace/`, `input/`, `artifacts/`, `workspace_changes/`, `context_content.py` | pin、附件、路径、原文内容与来源；大结果不得丢失 | IO adapter 与领域引用分离；沙箱方案以后讨论，路径检查不等于沙箱 |
| C19 | 事件 / 展示 / 用量：`events/`, `render/`, `runtime/resources/`, `pricing_catalog.py` | 因果链接、事件序列、stream、成本/usage、错误原因不丢 | UI 消费只读事件；模型内容不直接变终端控制序列；成本是配置快照 |
| C20 | 分发与运行身份：`runtime/runtime_protocol.py`, `run_bundle*.py`, `run_bundle_ledger.py` | module/config/resource 与 runtime 协议绑定；兼容性由实际产物证明 | manifests/能力协商；Git SHA 作溯源，不能替代运行时合同 |

## 主动与被动的关系

用户确认的被动模式是：**能力作为 Tool，被 Agent 调用**。`tools/tool.py` 的
`Tool.invoke()` 解析参数、调用具体函数并规范化结果；普通 Tool 不必启动另一个 Agent。
`agent/agent.py:414` 的 `Agent.as_tool()` 则将一次子 Agent 委派包装为 Tool，返回状态、输出、
continuation 和交互请求。这是一般 Tool 机制的一个用例。

主动模式包括运行过程中的观察与响应：`RuntimeHook` 在 before_model、on_tool_call、
on_context_limit 等阶段参与，产生受控 delta。外部文件/时间/事件监听是另一个 adapter 层，
需要过滤、去重、排队与唤醒策略。观察到事件不等于必须请求模型，也不自动授予工具权限。

命名需特别注意：Python `capabilities/__init__.py` 的 `ActiveCapability` 是有 `invoke()` 的
协议；`PassiveCapability` 别名指向 RuntimeHarness，`RuntimeHook` 又别名到它。这与用户本轮
描述的主动/被动视角相反。Rust 目标设计使用 **Callable / Observer** 表达，不改 Python API。
两者通过受控结果/delta 接回运行状态；SDK、Python facade、Protobuf 是接入方式，不定义被动模式。

直接来源：[Tool.invoke](https://github.com/haoxiang-xu/unchain/blob/d2aa98f54a9daa4862ba4cf529fe12406e380e34/src/unchain/tools/tool.py)、
[Agent.as_tool](https://github.com/haoxiang-xu/unchain/blob/d2aa98f54a9daa4862ba4cf529fe12406e380e34/src/unchain/agent/agent.py#L414)、
[Capability / Hook 别名](https://github.com/haoxiang-xu/unchain/blob/d2aa98f54a9daa4862ba4cf529fe12406e380e34/src/unchain/capabilities/__init__.py)。

已核对的 Python 基线有 `RuntimeEventBridge`（运行事件规范化）、Hook（阶段观察）、
Character 决策/日程规则、持久 Jobs。尚不能据此声称已有一个通用、可恢复的外部 listener 调度层。
PuPu 的 `always-on-agents.md` 是历史愿景材料；本项目不把其中讨论项当作已经交付。

## Rust 过程中值得一起整理的地方

1. 将外部输入、运行命令、观测事件分开。输入会导致决定，日志不能反过来隐式控制核心。
2. 每个 Run/Invocation 明确一个状态提交者；并发 IO 通过有界队列交回结果，控制锁不跨外部等待。
   单写入者不等于 owner 可以持锁等待 child/网络，也不表示所有运行共用一个全局状态 owner。
3. 把 effect intent、执行、receipt、持久提交分开，不承诺任意远程副作用 exactly-once。
4. 将 Provider SDK 的类型留在 adapter 内；可保留原生 extension 数据，不强行丢成最低公分母。
5. 压缩只生成模型视图。任务待办、审批状态、原文证据和记忆各有自己的身份。
6. 生命周期 hook 的顺序、错误和取消规则要成为合同，而不靠注册顺序碰巧正确。

这些是候选重构方向。每项行为变化仍需独立决定和对照测试，不直接改动 Python 基线。

## 已在源码中看到的具体整理点

- `tools/` 同时包含轻量工具定义与依赖 kernel 的执行 Hook；“工具原语是基础层”不等于整个
  Python `tools` 包没有内部依赖。Rust 应按职责拆，避免照目录复制依赖方向。
- `HarnessContext.event_payload()` 需要把 toolkit、loop、callback 等 live handles 按引用传递，
  其余内容深拷贝。这说明运行数据与可执行资源目前共用一个事件容器；Rust 可以将两者类型化分开。
- `RuntimePhase` 的源码包含 `on_context_limit` 和两个保留持久屏障。文档中的阶段数量描述
  并非完整合同，因此首个迁移样例以固定版本源码和实际调用次序为准。
- `ContextCompressor` 是明确的公共 API，但没有自动切换 `ContextModule` 或 PuPu；Rust
  不应把“某个压缩函数可用”记为“整个上下文运行路径已接入”。
- Jobs 的当前文档明确区分 host-local durable worker 与未来自动 wakeup。不能把后台进程
  supervisor 直接当成已经实现的主动监听/调度器。
