# 复用开源：按模块决定，不先重造，也不把所有框架装进来

研究日期：2026-10-24 UTC。[仓库元数据快照](evidence/upstream-research.json)保存来源、
上游声明的许可识别、归档状态和最近 push。未归档或 push 很新都不等于维护质量已通过。
仓库级 SPDX 元数据不代表传递依赖许可已审核；`NOASSERTION`/空值需读实际 LICENSE/Cargo。

## 四种接入方式

2026-10-30 补充：新 TUI 采用锁定版本的公开 **npm 包** `@opentui/core` + `@opentui/react`，
与 Cargo 依赖分别管理；详见 [ADR-0005](decisions/0005-opentui-and-box-platform.md)。不复制 OpenCode 私有 workspace。

| 方式 | 适用条件 | 我们实际要维护的内容 |
| --- | --- | --- |
| Cargo crate + lockfile | 上游有合适的独立接口，领域逻辑可放 adapter 后 | 锁定版本、feature、升级对照、依赖审查；本轮 Ratatui/Crossterm 用此方式 |
| 维护 fork | 确实需要改上游内部，adapter 无法解决 | 固定 revision、最小差异、原始来源、上游合并/安全修复跟进、退出计划 |
| 直接引入源码 | 很小且边界稳定的实现，或无法独立打包的必要模块 | 逐文件来源/revision、变更、许可/NOTICE、测试和后续更新；大型框架整包复制成本很高 |
| `cargo vendor` | 离线/可复现分发需要 | 依赖来源镜像与锁定；它仍是外部依赖快照，不等于我们维护了源码 fork |

因此初始选择是：成熟底层库先用锁定 crate；复杂 Agent 框架先验证可抽取模块，必要时小 fork。
不统一规定“所有库都直接依赖”或“所有库都复制源码”。每次接入写一条决定记录再实施。

## 首批候选与当前决定

2026-10-25：用户已选择 **rust-genai / `genai`** 作为统一模型接入库，见
[ADR-0003](decisions/0003-rust-genai-model-access.md)；另选择 **models.dev 数据源与官方 rmcp**，分工见
[ADR-0004](decisions/0004-model-catalog-and-mcp.md)。原生引擎接入与独立实验分开记录。

| 职责 | 候选 / 一手来源 | 选择理由与必须验证的点 | 接入状态 |
| --- | --- | --- | --- |
| 新终端前端 | [OpenTUI](https://github.com/anomalyco/opentui)，公开 core + React 包 | Anomaly/OpenCode 生态，复用布局、输入、滚动和 Markdown；运行时/native assets 和退出需实测 | **0.8.0 已锁定，C1 macOS arm64 PTY 已验**；独立 Bun 进程 + Rust 后端 |
| 旧 TUI 绘制 | [Ratatui](https://ratatui.rs/), [TestBackend](https://docs.rs/ratatui/latest/ratatui/backend/struct.TestBackend.html) | 保留现有 M0 fixture 证据；不再作为新前端路线 | **采用 crate 0.30.2**，仅旧实验台 |
| 终端输入/恢复 | [Crossterm](https://github.com/crossterm-rs/crossterm) | 与 Ratatui 配套；Press/Release、raw mode、退出恢复需要测试 | **采用 crate 0.29.0** |
| TUI 备选 | [Cursive](https://github.com/gyscos/cursive/blob/main/README.md) | View/dialog/callback 组织方式；本实验台更需要直接画状态和时间线，因此先选 Ratatui | 未安装；不声称完成全面性能比较 |
| 并发、队列、取消 | [Tokio](https://tokio.rs/tokio/tutorial/channels), tokio-util CancellationToken | 有界队列；领域核心不直接把 channel 当持久 inbox | 候选 crate；出现真实异步 IO 时接入 |
| 序列化/类型 | [Serde](https://serde.rs/), serde_json，必要时 schemars | 明确未知字段、重复 JSON key、数值范围、null/缺省与来源哈希 | 候选 crate；先定真实领域合同 |
| HTTP/stream | 模型协议由 [genai](https://github.com/jeremychone/rust-genai) 处理；非模型 HTTP 按需评估 [reqwest](https://github.com/seanmonstar/reqwest) | OpenBox 仍验证超时、取消、流式事件、错误体和发送后不确定性；HTTP 成功不等于模型任务成功 | 不自建各厂商模型 stream parser；实际依赖/features 待接入核定 |
| LLM/provider 模块 | [rust-genai / genai](https://github.com/jeremychone/rust-genai) | 原生 Rust 统一模型接口；保留原生字段、工具链、usage 与错误/取消语义。维护集中度和升级需要持续核查 | **已选外部 crate；接入 NOT_STARTED，验收 NOT_RUN**，见 ADR-0003 |
| 模型目录 / 能力 / 价格参考 | [models.dev](https://github.com/anomalyco/models.dev) | 校验并固定本地快照；区分模型/host、Unknown、来源与覆盖。目录不证明 genai 支持，不自动改变 endpoint、权限或核价信任链 | **已选数据源；接入 NOT_STARTED，验收 NOT_RUN**，见 ADR-0004；不引入 JS 框架 |
| LLM 备选参考 | [Rig 模型层](https://docs.rs/rig-core/0.45.0/rig_core/) | 可独立复用模型层；本次选择 genai，不引入其 AgentRuntime | 研究参考，未安装 |
| 完整 Agent 参考 | [Goose](https://github.com/aaif-goose/goose), [Codex Rust workspace](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml) | 看 CLI/runtime/协议/工具的拆分与测试；产品内部 crate 不自动是稳定公共 SDK | 参考与潜在小模块来源；未复制源码 |
| MCP | [官方 rmcp 3.12.0](https://github.com/modelcontextprotocol/rust-sdk/releases/tag/rmcp-v3.12.0) | 复用 stdio client/server；验证真实调用和错误。产品授权、取消与其它传输按使用范围单独验收 | **独立 stdio Callable 已验**；依赖固定在独立实验 workspace，原生引擎和 Builder 接入待验 |
| 外部文件监听 | [notify](https://github.com/notify-rs/notify) | 跨平台事件差异、重复事件、编辑器原子保存、网络盘/失联/补扫策略 | 候选 crate；主动入口第一种真实来源仍待选 |
| Journal / SQLite | [rusqlite](https://github.com/rusqlite/rusqlite)；异步场景再比较 sqlx | 事务、CAS、migrations、阻塞边界、bundled SQLite 产物成本 | 候选；不会因此直接读写 Python 生产 DB |
| 事件观测 | [tracing](https://github.com/tokio-rs/tracing) | 调试 span 与可恢复领域 journal 分开；脱敏、因果 ID 与队列丢失可见 | 候选 crate |
| Token/文本处理 | [Hugging Face tokenizers](https://github.com/huggingface/tokenizers) 等 | 先保留现有估算合同；真实 tokenizer 会改变预算语义，需模型/语言和二进制成本评估 | 研究候选，不与估算器混为一谈 |
| Protobuf / RPC | [prost](https://github.com/tokio-rs/prost), [gRPC Rust / tonic](https://github.com/grpc/grpc-rust), 官方 protobuf Rust | 区分序列化和传输；unknown fields、可选值、代码生成、工具链版本逐项验证 | **延后实现**；TUI 不依赖它 |
| 外部 Harness 会话 | [官方 Rust ACP SDK 5.6.1](https://github.com/agentclientprotocol/rust-sdk/releases/tag/v5.6.1) 或 harness 原生服务协议 | ACP 探针用 SDK 编解码 v1 `initialize`。OpenBox 单独监督子进程、剥离继承环境、限制 stdio 和时间、检验进程组清理 | macOS arm64 离线初始化已验；隔离 Linux 来宾实验另验会话创建及登录前分支。账户、工具、权限和真实 Host 集成待验 |
| Box 执行环境/隔离 | [vfkit 0.6.4](https://github.com/crc-org/vfkit/releases/tag/v0.6.4) 本地实验；仍评估 OCI 交付 | 复用单 VM 引导和设备，OpenBox 管来宾配置和工具合同。按来宾与宿主观察确认声明范围 | **无网卡来宾、合成只读块和独立 Callable 已验**；生产的目录、凭据、权限和隔离后端资格待验 |
| 进程内 Python 备选 | [PyO3](https://pyo3.rs/) | 零 RPC 但涉及 ABI、GIL/并发、崩溃与打包，不能作为默认决定 | 延后比较 |

首轮设计没有引入上述生产依赖或安装 models.dev 运行快照。
真实安装集合可由 `cargo metadata --locked` 及 Cargo.lock 检查。

2026-10-30 的 OpenTUI/平台补充同样只有文档：没有新增 npm/Cargo manifest、锁文件、UI runtime 或执行后端。
genai/models.dev/rmcp 选择适用于原生 harness/显式服务，外部 harness 仍使用其自己的协议栈。

## 从现成项目吸收的坑，转成我们的测试

2026-11-28 C1 选择 [Axum 0.8.8](https://crates.io/crates/axum/0.8.8)（MIT）处理 HTTP/1 与 SSE，使用 [Tokio 1.52.3](https://crates.io/crates/tokio/1.52.3)（MIT）运行本地 IO，Serde/serde_json 编解码，getrandom 从 OS 生成每次启动的连接凭据。依赖由 Cargo.lock 固定。网络库承担请求边界、异步 IO 和 SSE 编码，Host 保持会话、审批和回执的权威。当前覆盖本地 loopback 的确定性场景。升级时重跑实际 Host/客户端配对、鉴权、断线、慢订阅和停止用例。

1. Ratatui 官方提供 [TestBackend 与 Buffer 测试说明](https://ratatui.rs/recipes/testing/)。
   测到一帧画面不等于操作有效：本轮测试发送按键并检查审批、状态和证据，再验证画面；另做 PTY 退出恢复。
   后续真实异步 IO 不应堵住输入/重绘线程；M0 的同步循环仅处理内存脚本。
2. Tokio [broadcast 文档](https://docs.rs/tokio/latest/tokio/sync/broadcast/)明确有落后接收者丢失消息的 `Lagged` 情形。
   因此它适合可补齐的观测流，不能单凭 broadcast 宣称监听事件或 journal 持久可靠。
3. Notify 的 [Known Problems](https://docs.rs/notify/latest/notify/#known-problems)提醒文件系统、平台和编辑器行为不同。
   第一个 listener 要测重复/合并事件与重扫；“收到过一次本地事件”不是不丢事件的证据。
4. Prost 有 [unknown-field 检测讨论 #451](https://github.com/tokio-rs/prost/issues/451)。
   我们把 unknown-field round-trip 作为选型测试，不凭“用了 Protobuf”推断某个库一定保留未知数据。
5. Rig 当前 README 呈现的能力覆盖多个层次，而 Codex/Goose 是完整 Agent 产品。
   复用应围绕一个明确接口，先用自己的运行/回执/审批合同验证；这属于本项目的设计判断，
   不是声称这些项目已经违反了 Unchain 的合同。
6. 自己的 Python 摘要试验也出现过“原文都在，但模型把已观测值改成等待用户确认”的问题。
   因而 Rust 版必须分开测原文字节、工具链、摘要语义和任务续做，不能只跑序列化测试。

## 每次依赖决定记录什么

目的、实际使用模块、候选对比、版本/revision、接入方式、所需改动、许可与 notices、
传递依赖/features、MSRV/平台/二进制成本、安全修复与升级路径、替换成本、测试证据。
未来确实要维护 fork 时，再建立 upstream-diff 记录；现在不为所有候选库先开 fork。
