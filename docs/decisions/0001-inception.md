# ADR 0001：以行为切片重建，先建立实验台

日期：2026-10-24 UTC。状态：本轮范围已实施；后续生产接口为可修订设计。

决定：独立 `OpenBox` 仓库，保持 Python 版继续交付；共享核心支持主动观察响应与被动 Tool 调用。
先盘点、画图和搭可执行 TUI，不先引入 Protobuf、持久 DB 或完整第三方 Agent 框架。
采用 Ratatui/Crossterm crate，并保留 Cargo.lock；其他依赖按模块决定接入方式。

项目正式名称为 **OpenBox**。第一步以整体盘点、架构整理和建仓为交付；TUI 雏形作为实验附件，
不在这一阶段继续扩展生产实现。后续逐组件推进，没有整库重写截止日期。

M0 的 `App` 是可丢弃的场景驱动器，模拟输入、模型决定、审批和效果计数。
它验证实验台的操作与观察通路，不冻结生产领域模型，也不计作 Python 组件迁移完成。
未来真实模块接入时，应替换脚本部分，不在 TUI 内再长出一份运行核心。

用户已确认：“被动”是作为 Tool，被 Agent 调用。固定 Python 源码中，`Tool.invoke()`
是一般调用入口；`Agent.as_tool()` 是将 Agent 委派包装为 Tool 的特殊情况。
主动模式包含运行阶段 Hook 观察；通用外部 listener 是后续扩展，不能据此宣称 Python 已有完整调度器。
设计文档使用 Callable/Observer，避免与 Python 当前 `ActiveCapability`（invoke）和
`PassiveCapability`/`RuntimeHook`（阶段观察）的命名视角相反而混淆。SDK/Protobuf 是独立接入层。
沙箱只留设计位置，Rust 内存安全不被表述为 OS 隔离。

对用户当前 PuPu 版本不做变更；#457 的 HOLD 不因这个长期项目而解除。
