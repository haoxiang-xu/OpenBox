# OpenBox

OpenBox is a long-term Rust redesign of [Unchain](https://github.com/haoxiang-xu/unchain), developed component by component.

**长期并行项目，按模块推进，不设整库重写截止日期。** 能力既可主动观察并响应，也可作为 Tool 被 Agent 调用；迁移过程中重新整理共享的执行语义、数据流和恢复规则。

**第一步：整体盘点、架构整理、建立独立仓库。** 这一阶段先把现有行为、职责边界、复用选择和对照标准讲清楚，再逐个组件实施。

仓库附带一个 **scripted TUI 实验雏形**，供后续观察流程使用。当前生产模块尚未迁移；真实模型、外部监听、持久恢复和 Python 桥接仍在后续阶段。

## 先看这几份材料

- [核心逻辑盘点](docs/core-inventory.md)：Python 当前有什么、每个模块负责什么、迁移时不能丢什么。
- [架构总图](docs/architecture.md)：主动监听与作为 Tool 被调用如何共用执行/结算核心；普通工具、按需 AgentRuntime、子 Agent、证据与恢复的边界。
- [开源复用与依赖选择](docs/reuse.md)：逐库研究，区分 crate、fork、源码引入和离线 vendor。
- [持续迁移路线](docs/roadmap.md)：每次一小块，以行为对照通过为完成标准。
- [边界与兼容测试](docs/contracts.md)：TUI 直连、未来 Python/Protobuf 桥接、恢复和副作用规则。
- [验证记录](docs/validation.md)：本轮实际验证的内容和尚未验证的内容。
- [共享 Harness 研究库](https://github.com/haoxiang-xu/central-workspace/tree/main/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses)：跨项目复用的上游经验与阅读账本（私有，需仓库权限）；本仓只记录自己的设计选择。

Python 参考版本固定为 `dev@d2aa98f54a9daa4862ba4cf529fe12406e380e34`。
当前源码盘点为 340 个 Python 文件、151,223 行；这是范围测量，不是需要逐行翻译的清单。

## 运行实验台

需要 Rust stable：

```sh
cargo run -p openbox-lab
cargo run -p openbox-lab -- --active --headless
cargo run -p openbox-lab -- --headless --deny
cargo test --workspace --locked
```

`1` 选择 Agent 调用 Tool 的场景，`2` 选择运行阶段 Observer/Hook 场景；空格逐步推进，`y/n` 处理实验审批，`r` 重置，`q` 退出。
两个场景都使用本地预设数据，没有模型请求、真实文件写入或外部监听。Tool 场景保留调用与返回的关联 ID；它只是演示流程，尚未实现真实 Tool 分派。测试和 TUI 共用同一个 Rust 场景驱动器；不需要先接 Protobuf。

当前只引入 Ratatui、Crossterm 及其锁定的传递依赖。后续开源模块按评估记录逐项接入，不预装所有候选框架。

已选 **models.dev（模型目录数据源）**、**rust-genai / `genai`（模型调用协议）** 和 **官方 rmcp（MCP 工具协议）**。OpenBox 保留配置解析、权限、执行、预算、证据和恢复；分工见 [ADR-0004](docs/decisions/0004-model-catalog-and-mcp.md)，genai 原决定见 [ADR-0003](docs/decisions/0003-rust-genai-model-access.md)。选型已确认，代码接入与兼容验收尚未开始。

## 每个模块的完成定义

1. 固定 Python 行为样例和来源版本。
2. 明确保留、改变和暂缓的行为；重构改变语义时记录设计决定。
3. Rust 实现通过正常、失败、重试、恢复等适用样例。
4. 在实验台上可观察输入、输出、原始证据、状态转换和错误。
5. 记录依赖、性能和兼容性证据，再扩大接入范围。

Python 和 PuPu 继续各自现有的交付路径。Rust 的进度不自动改变 PuPu Release 范围或已 HOLD 的 #457。

License: Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
