# OpenBox

OpenBox 是封装 harness、MCP、Skills 与语言运行环境的 Box 平台，也是 [Unchain](https://github.com/haoxiang-xu/unchain) 原生引擎的长期 Rust 重整项目，按组件推进。

**PuPu 面向多种 harness 提供桌面 UI；OpenBox 管理可配置、可调用、可监督的运行环境。** 原生 Rust harness 是一种选择，外部 harness 保留自己的运行循环，通过能力明确的 adapter 接入。Agent Builder 服务于这些 Agent/Box 的构建、验证与交付。

**长期并行项目，不设整库重写截止日期。** 原生能力既可主动观察并响应，也可作为 Tool 被 Agent 调用，二者共享执行与结算核心。Box 的环境打包与实际隔离分别声明。`vfkit` 已用于本地 VM、只读设备和 Callable 实验，生产隔离与分发资格另行验收。

新终端前端采用 **OpenTUI + React，独立 Bun 进程，Rust 后端**。C1 已有可运行的本地确定性切片，进度与验收范围见[工程计划](docs/engineering-milestones.md#c1opentui-与-rust-host-真正往返)。

## 先看这几份材料

- **Current architecture (2026-12-03): [OpenBox on Goose](docs/goose-architecture.md)** and [ADR-0006](docs/decisions/0006-goose-native-foundation.md). Goose is the general agent harness; OpenBox owns tool environments, policy and execution facts; PuPu owns UI and Builder. Pages below that describe a native Rust harness are history where they conflict. In 0.2.x Goose runs only in PuPu dev mode behind an explicit switch; current PuPu features keep their routes.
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

## 运行 C1 OpenTUI

需要 Rust stable、Bun 1.3.14 和 Python 3。在仓库根目录运行以下命令。

```sh
cargo build -p openbox-host --locked
(cd apps/openbox-tui && bun install --frozen-lockfile --ignore-scripts)
python3 apps/openbox-tui/launcher.py
```

F2 提交草稿，F3/F4 批准或拒绝，F5 停止，F6 查询，F10 离开界面。离开后由 launcher 保留 Host，回车重新接入，`q` 显式结束 Host。若 Bun 安装在独立目录，可传 `--bun` 和实际路径。会话、工具回执和产物均来自 Rust 的本地确定性场景，模型请求数为零。

## 验证 C2 离线引擎候选

在 macOS arm64 上，用官方归档建立完整候选，再离线验证 Codex ACP、Claude ACP 与原生 Codex App Server。用 `--archives <归档目录>` 替换 `--download` 可以用已有归档，目标 `bundle` 目录须尚未存在。

```sh
cargo build --locked -p openbox-engine-probe
candidate_dir=$(mktemp -d)
python3 -B apps/openbox-engine-probe/stage_candidates.py "$candidate_dir/bundle" --download --include-node
python3 -B apps/openbox-engine-probe/offline_gate.py \
  --probe "$PWD/target/debug/openbox-engine-probe" \
  --staged-root "$candidate_dir/bundle"
```

候选检查只发本地初始化消息。真实会话、认证、权限和模型工具闭环分别验收。验证范围与固定产物见[记录](docs/validation.md#2026-11-28-c2-固定适配器离线初始化)。

隔离来宾会话准备可用 [engine_readiness.py](apps/openbox-box-probe/engine_readiness.py) 复跑。该命令读取固定的 vfkit、Alpine ISO 和本地候选文件，只发送 ACP 初始化与新建会话。被动工具和独立 MCP 实验的实际配对见 [C3 验收](docs/validation.md#2026-11-28-c3-本地虚拟机实验)。

Host 以 `--offline-engine-sessions <绝对 vfkit 路径> <绝对 ISO 路径> <绝对候选目录>` 显式启用 Linux 来宾的引擎控制。实际 HTTP 验收入口为 [engine_control_offline.py](apps/openbox-host/tests/engine_control_offline.py)。候选文件布局由 [engine_readiness.py](apps/openbox-box-probe/engine_readiness.py) 声明。该路径只允许启动、查询和停止离线引擎。

## 运行旧 Ratatui 实验台

需要 Rust stable：

```sh
cargo run -p openbox-lab
cargo run -p openbox-lab -- --active --headless
cargo run -p openbox-lab -- --headless --deny
cargo test --workspace --locked
```

`1` 选择 Agent 调用 Tool 的场景，`2` 选择运行阶段 Observer/Hook 场景；空格逐步推进，`y/n` 处理实验审批，`r` 重置，`q` 退出。
两个场景都使用本地预设数据，没有模型请求、真实文件写入或外部监听。Tool 场景保留调用与返回的关联 ID；它只是演示流程，尚未实现真实 Tool 分派。测试和 TUI 共用同一个 Rust 场景驱动器；不需要先接 Protobuf。

原生 harness 已选 **models.dev（目录）**、**rust-genai / `genai`（模型协议）** 和 **官方 rmcp（MCP）**；外部 harness 默认保留自己的 provider/工具协议。分工见 [ADR-0004](docs/decisions/0004-model-catalog-and-mcp.md)、[ADR-0003](docs/decisions/0003-rust-genai-model-access.md)。`rmcp` 已通过独立 stdio 实验，原生引擎接入按独立路线推进。

## 每个模块的完成定义

1. 固定 Python 行为样例和来源版本。
2. 明确保留、改变和暂缓的行为；重构改变语义时记录设计决定。
3. Rust 实现通过正常、失败、重试、恢复等适用样例。
4. 在实验台上可观察输入、输出、原始证据、状态转换和错误。
5. 记录依赖、性能和兼容性证据，再扩大接入范围。

Python 和 PuPu 继续各自现有的交付路径。Rust 的进度不自动改变 PuPu Release 范围或已 HOLD 的 #457。

License: Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
