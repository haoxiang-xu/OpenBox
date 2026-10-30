# ADR-0005：OpenTUI 独立前端与多 Harness Box 平台边界

- 日期：2026-10-30（America/Vancouver）
- 状态：**ACCEPTED：用户选择 OpenTUI、Rust 后端与前后端分离，并确认 PuPu 多 harness UI / Box 环境方向。接口细节 PROPOSED，接入 NOT_STARTED，验收 NOT_RUN。**
- 前置：[共享执行核心](0002-shared-execution-core.md)、[原生模型和 MCP 分工](0004-model-catalog-and-mcp.md)。

## 决定

1. 新 TUI 采用公开发布的 `@opentui/core` + `@opentui/react` 外部依赖，独立 Bun 进程；Rust 提供 UI 无关的后端。使用锁定的发布物和运行时，不复制 OpenCode 私有 TUI workspace、不让 Rust 直接绑定 OpenTUI 的 Zig FFI。
2. 初期本地交互拟用 loopback HTTP JSON 命令 + fetch SSE 订阅，便于 UI 重连而后端继续存活；同一语义由 headless 验证。它不是既定 PuPu 插件传输，也不是 ACP/MCP。Protobuf 不作为先决条件。具体 wire/schema 在最小探针中核定。
3. PuPu/OpenTUI/headless 与 harness、环境管理解耦。OpenBox 原生 harness 复用 Callable/Observer 核心；外部 harness 经能力化 adapter 保留自己的循环。Box 封装 harness、MCP、Skills、语言环境及资源策略，隔离保证由具体执行后端核定。

## 为什么这样选

用户优先希望复用已有终端组件并保留定制空间。OpenTUI 属于 Anomaly/OpenCode 生态，提供公开 UI 包；成品 OpenCode TUI 的内部包依赖其服务与 workspace，不能当作通用组件库。Codex TUI 也有自己的协议和工作区依赖。我们复用渲染/交互组件，自行维护小的领域展示与控制接口。

此前共享研究推荐先评估 Toad/ACP 成品客户端；**本决定取代该候选优先级**。现有 Ratatui/Crossterm M0 保留为已验证的脚本实验，不再作为新产品前端路线；没有在本次删除、迁移或添加任何运行依赖。

## 成本与限制

这是“Rust 核心 + 独立 UI 运行时”，不是纯 Rust 单二进制。OpenTUI 0.8.0 为研究发布基线；官方包声明 Bun >=1.3.14，React >=19.2.0；Node 路线要求 >=26.4.0 与 experimental FFI，且 React 没有专门 Node CI lane。因此首个验证使用 Bun；打包、native assets、平台/终端组合需实测。OpenTUI 不提供我们的运行语义、Box 管理或跨 harness 兼容。

初期本地端口、鉴权、bounded stream 与 host lifetime 增加少量合同工作，但避免把进程退出与 UI 重连混为一谈。首次探针只承诺 host 存活期间的内存查询，磁盘恢复另行实现。实际容器/VM、安全沙箱和跨平台分发未选型。

## 依据与验收

- [OpenTUI v0.8.0](https://github.com/anomalyco/opentui/releases/tag/v0.8.0)，tag 对应 commit `738067f47e940dcec3f5aab74868908574335c6c`；[core manifest](https://github.com/anomalyco/opentui/blob/738067f47e940dcec3f5aab74868908574335c6c/packages/core/package.json)、[React manifest](https://github.com/anomalyco/opentui/blob/738067f47e940dcec3f5aab74868908574335c6c/packages/react/package.json)。
- [运行时/平台支持](https://opentui.com/docs/getting-started/runtime-support/)、[React](https://opentui.com/docs/bindings/react/)、[测试](https://opentui.com/docs/core-concepts/testing/)。网页可能随版本变化，实施以实际发布包和同版本文档为准。
- [共享研究与后续决定](https://github.com/haoxiang-xu/central-workspace/tree/codex/openbox-opentui-box-design/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/updates)。
- 详细设计：[平台架构](../platform-architecture.md)、[TUI 接入与最小测试](../tui-integration.md)、[边界合同](../contracts.md)。本次仅文档，不以选型替代任何兼容测试。
