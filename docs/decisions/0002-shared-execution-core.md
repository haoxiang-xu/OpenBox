# ADR-0002：共享执行与结算核心，AgentRuntime 按需使用

- 日期：2026-10-23（America/Vancouver）
- 状态：**PROPOSED / 设计评审输入，未实施**
- 上文：[ADR-0001](0001-inception.md)
- 职责、图与验收：[architecture.md](../architecture.md)

## 问题

主动监听/响应与作为 Tool 被 Agent 调用都需要权限、取消、证据和恢复规则。分别造循环会使语义漂移；所有调用都包成 Agent.run，又会强迫普通工具拥有模型上下文与推理成本。M0 scripted 场景尚未证明生产路径已统一。

## 目标选择

共享命令准入、能力目录、权限/审批、效果监督、receipt 校验与结算。普通 Callable 用 Invocation 即可执行；需要推理时，AgentRuntime 使用同一核心，独立拥有 RunState 和 Context。

RuntimeObserver 经 snapshot→proposal→gate 参与已有 Run；外部 Listener 经 Inbox/TriggerPolicy 决定动作。展示/telemetry 单独只读。共享实现不等于共享状态：每个 Run/Invocation 独立 owner、generation、scope，副作用逐 operation/attempt 留账。

Agent.as_tool 先登记父 Invocation/delegation 与 child identity，启动独立子 Run；子完成后仅结算原父调用。

## 否决的替代方案

| 方案 | 原因 |
| --- | --- |
| 主动与被动两套引擎 | 同一能力有两种权限、完成和恢复语义，修复难一次覆盖 |
| 所有事件/工具启动 Agent.run | 改变普通工具语义，增加不必要请求与状态；事件不必逐条推理 |
| 万能 Context/Execution/bus | 混淆身份、寿命与权限；插件可能绕过状态/回执校验 |
| 先建分布式 actor/完整 workflow 平台 | 尚无真实 adapter 与交付需要，空抽象无法证明故障和资源合同 |

## 代价与边界

Run、Invocation、Effect 分开，路由更明确也增加类型。监听区分源接纳、输入消费和执行/投递结果；不能只维护一个 cursor。父 Waiting 释放调度额度，但效果额度和资源 lease 不可随意释放；首版限制祖先会话重入。

原始证据与原生 metadata 带来存储/隐私责任，retention 与回查能力一起设计。Unknown 和无人交互须向调用方明确表达，不能用假成功或无界重试隐藏。

这不是 Rust 签名、crate 或跨语言 schema 的冻结。BC/SEQ/AC 见 [contracts.md](../contracts.md)，生产路径仍 DESIGN_PENDING/NOT_RUN。研究候选约束不是本项目测试结果。
