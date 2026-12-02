# OpenBox

OpenBox 是封装 harness、MCP、Skills 与语言运行环境的 Box 平台，也是 [Unchain](https://github.com/haoxiang-xu/unchain) 原生引擎的长期 Rust 重整项目，按组件推进。

**PuPu 面向多种 harness 提供桌面 UI；OpenBox 管理可配置、可调用、可监督的运行环境。** 原生 Rust harness 是一种选择，外部 harness 保留自己的运行循环，通过能力明确的 adapter 接入。Agent Builder 服务于这些 Agent/Box 的构建、验证与交付。

**长期并行项目，不设整库重写截止日期。** 原生能力既可主动观察并响应，也可作为 Tool 被 Agent 调用，二者共享执行与结算核心。Box 的环境打包与实际隔离分别声明；容器/VM 等执行后端尚未选择，现有实验没有沙箱保证。

原生引擎的 **OpenTUI + React** 已通过本地 M2 验收。它由独立 Bun 进程启动、连接 Rust 后端，经审批执行工具并把回执传回真实的本地 Qwen3。

## 先看这几份材料

- [核心逻辑盘点](docs/core-inventory.md)：Python 当前有什么、每个模块负责什么、迁移时不能丢什么。
- [平台架构与总图](docs/platform-architecture.md)：PuPu/OpenTUI/headless、Box Host、harness adapters、运行环境与实际隔离的边界。
- [原生 harness 架构](docs/architecture.md)：主动监听与作为 Tool 被调用如何共用执行/结算核心；外部 harness 不必采用这套内部实现。
- [OpenTUI 接入与最小交互测试](docs/tui-integration.md)：复用/自建清单、小接口、传输取舍、T01–T08 与真实 API 测试时点；[选型决定](docs/decisions/0005-opentui-and-box-platform.md)。
- [开源复用与依赖选择](docs/reuse.md)：逐库研究，区分 crate、fork、源码引入和离线 vendor。
- [持续迁移路线](docs/roadmap.md)：每次一小块，以行为对照通过为完成标准。
- [工程 Capstone 与 Checkpoint](docs/engineering-milestones.md)：平台/交付与原生引擎两条路线、七个可验收成果、工期假设、大检查点和真实 API 测试时点。
- [边界与兼容测试](docs/contracts.md)：TUI 直连、未来 Python/Protobuf 桥接、恢复和副作用规则。
- [验证记录](docs/validation.md)：本轮实际验证的内容和尚未验证的内容。
- [共享 Harness 研究库](https://github.com/haoxiang-xu/central-workspace/tree/main/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses)：跨项目复用的上游经验与阅读账本（私有，需仓库权限）；本仓只记录自己的设计选择。

Python 参考版本固定为 `dev@d2aa98f54a9daa4862ba4cf529fe12406e380e34`。
当前源码盘点为 340 个 Python 文件、151,223 行；这是范围测量，不是需要逐行翻译的清单。

## 运行原生 OpenTUI

需要 Rust stable、Bun 1.3.14 和本机 Ollama 中的模型。Host 按声明的上下文窗口规划每次请求，
而 genai 0.7.6 无法向 Ollama 发送 `num_ctx`，所以模型必须用 Modelfile 显式设置同一个窗口，
Host 启动时经 `/api/show` 核对，不一致就拒绝启动：

```sh
printf 'FROM qwen3:14b\nPARAMETER num_ctx 8192\n' > Modelfile.openbox
ollama create qwen3-openbox -f Modelfile.openbox
```

从仓库根目录执行（后三个参数依次为 Ollama 地址、模型、`num_ctx`）：

```sh
cargo build --locked -p openbox-native-host
cd apps/openbox-native-tui
bun install --frozen-lockfile
bun --no-env-file src/main.jsx ../../target/debug/openbox-native-host 127.0.0.1:11434 qwen3-openbox 8192
```

输入任务后按 F2。可用 F3 允许、F4 拒绝、F5 取消和 F10 退出。每次启动提供一次工具任务，
显示模型回复、SHA-256 回执和 token 用量。[M2 实测与离线复跑](docs/evidence/native-m2-tui.md)。

## 运行现有 Ratatui 实验台

需要 Rust stable：

```sh
cargo run -p openbox-lab
cargo run -p openbox-lab -- --active --headless
cargo run -p openbox-lab -- --headless --deny
cargo test --workspace --locked
```

`1` 选择 Agent 调用 Tool 的场景，`2` 选择运行阶段 Observer/Hook 场景；空格逐步推进，`y/n` 处理实验审批，`r` 重置，`q` 退出。
两个场景都使用本地预设数据，没有模型请求、真实文件写入或外部监听。Tool 场景保留调用与返回的关联 ID；它只是演示流程，尚未实现真实 Tool 分派。测试和 TUI 共用同一个 Rust 场景驱动器；不需要先接 Protobuf。

原生 harness 已选 **models.dev（目录）**、**rust-genai / `genai`（模型协议）** 和 **官方 rmcp（MCP）**；外部 harness 默认保留自己的 provider/工具协议。分工见 [ADR-0004](docs/decisions/0004-model-catalog-and-mcp.md)、[ADR-0003](docs/decisions/0003-rust-genai-model-access.md)。genai 的单工具 Ollama 路径已通过 [M2 验收](docs/evidence/native-m2-tui.md)。

## 每个模块的完成定义

1. 固定 Python 行为样例和来源版本。
2. 明确保留、改变和暂缓的行为；重构改变语义时记录设计决定。
3. Rust 实现通过正常、失败、重试、恢复等适用样例。
4. 在实验台上可观察输入、输出、原始证据、状态转换和错误。
5. 记录依赖、性能和兼容性证据，再扩大接入范围。

Python 和 PuPu 继续各自现有的交付路径。Rust 的进度不自动改变 PuPu Release 范围或已 HOLD 的 #457。

License: Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
