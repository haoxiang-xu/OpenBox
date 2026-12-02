# 本轮验证：M0 实验台与设计基线

观测日期：2026-10-24 UTC；本地 macOS arm64、Rust stable 1.99.1。

| 项目 | 结果 |
| --- | --- |
| Python 基线 | dev@d2aa98f54a9daa4862ba4cf529fe12406e380e34，独立只读克隆；原始工作目录未修改 |
| 源码盘点 | 340 个 Python 文件，151,223 行，按 20 个职责单元整理；顶层定义与位置存入机器清单 |
| 图探索 | 新索引绑定该固定 commit；概念 query + Agent/KernelLoop/Tool/as_tool context，再对照源码。flow discovery capped，不以未命中证明不存在 |
| TDD RED | 初始 4 个测试在未实现 App 时编译失败；被动 Tool 语义新增回归测试先因旧 SDK fixture 失败，再修正 |
| Cargo tests | 5 个行为测试；包含 Agent Tool 调用/返回关联、两种场景、等待/允许/拒绝、提前/迟到响应、终态、reset 与按键后渲染；实际输出见 evidence/tests.txt |
| Formatting / Clippy | fmt check 通过；clippy 全 targets 且 warnings-as-errors 通过 |
| Headless | 被动 Agent Tool 场景完成，返回保留 caller call ID；主动 Observer/Hook 场景拒绝后模拟写为零 |
| 真实终端 | 编译后二进制经 PTY 输入：主动场景 → 5 步 → 拒绝 → 退出；退出码 0，raw/echo 等终端属性恢复，alternate screen 正确退出 |
| 大图 | 2600×1900 原生矢量职责图，渲染检查；Mermaid 详细数据流已解析、导出 SVG 并检查 |
| 依赖研究 | 16 个上游仓库元数据快照，另核对 TUI 备选、测试/队列/监听/Protobuf 一手文档 |
| CI | 配置 Linux/macOS/Windows 的 fmt、clippy、test 和 headless smoke；远端结果以对应 commit 的 Actions 记录为准 |

源码和机器证据在 [evidence/](evidence/)；raw PTY capture 与构建/渲染日志另保存在
`/Users/red/.codex/artifacts/unchain-rust-inception-20261023/`。本轮未使用真实模型，不产生模型推理费用。

这是实验台的可操作性验证，不是 Python/Rust conformance。真实 provider、外部 watcher、
持久化/冷恢复、Protobuf、Python/PuPu 接入、沙箱与性能收益全部 **NOT_RUN**。
后续每个真实模块按 [contracts.md](contracts.md) 和 [roadmap.md](roadmap.md) 另行验收。

初始仓库没有 HEAD，GitNexus `scope=all` 的 HEAD diff 无法运行；首次提交使用完整 staged
diff（Git 的空树基线）检查所有新文件，并保留原始失败信息。后续正常提交使用 scope=all。
Rust 二进制入口和 draw 的上游图结果为 UNKNOWN；Cargo target、二进制闭包和测试调用已通过源码
补查确认，再通过编译、按键测试和 PTY 验证。step 的影响分析为 LOW，调用方为 on_key。

## 2026-10-23（America/Vancouver）：架构重整的验证

本次交付为 PROPOSED 设计文档、架构图、ADR-0002 和细化的 BC/SEQ/AC；生产模块仍未实现。
研究版本固定到 central-workspace `8f44525d646393c551ea4b093f397a2d887b9c56`，本项目采用判断见 [architecture.md](architecture.md)。

- 三组独立设计复核覆盖主动准入/游标、Callable/子运行、Rust 资源/压缩。修正了无 Run 的消费落点、Pending→outbox 崩溃空档、payload 保留语义、审批等待先留账，以及 Drop/Unknown 的资源边界。
- 总图为 2480×3000 原生可编辑 SVG；浏览器检查30个节点框、118个文字标签，无文字或画布溢出，并分区目视检查。详细图由 Mermaid CLI 12.0.0 解析导出，源文件与 SVG 一起保存。
- 文档相对文件链接、10个 BC、8个 SEQ、16个 AC 身份已检查；生产验收保持 NOT_RUN。
- `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked --offline -- -D warnings`、`cargo test --workspace --locked --offline` 通过；5个现有 workbench 测试只证明 M0 未回归，不证明目标核心已实现。
- GitNexus 绑定 OpenBox，在 `f606758` 基线上刷新本次文档；使用 scope=all 的完整 backend 输出检查，未依赖 CLI 仅列前15项的显示。变更为文档 section，风险 low、受影响执行流程0；另对 Git diff 确认 Rust 源码、Cargo manifest/lock 未改。

机器验证摘要见 [architecture-review-20261023.json](evidence/architecture-review-20261023.json)。
未请求真实模型、未执行上游测试，也没有进行生产 Listener、持久恢复或桥接验收。

## 2026-10-30：OpenTUI 与多 Harness Box 设计更新

本次只改文档、项目指引与架构图；Rust 源码、Cargo manifest/lock、前端依赖和 PuPu tickets 未改。

- 新增平台总图与 [平台边界](platform-architecture.md)、[TUI 接入/最小验收](tui-integration.md)、ADR-0005；原图明确为原生 harness 内部架构。
- 文档相对文件链接、JSON 语法、BC-001–015、SEQ-001–012 与 AC-001–023 的引用覆盖检查通过；Git diff whitespace 检查通过。
- Mermaid CLI 12.0.0 解析平台源并生成 SVG，Chrome 渲染后目视检查 915×1839、21 个节点；没有安装新 TUI 依赖。
- GitNexus 对 OpenBox 刷新索引并检查完整 `scope=all` 结果；实际变更仅文档 Section，无受影响执行流程。完整输出与差异范围检查留在本地审阅证据；不是生产行为验收。
- 未重新跑 Cargo/PTY/模型测试：现有实现未改，本轮需要的是设计一致性和图/链接检查。新方案 T01–T08、真实 Bun/Rust 配对、原生/外部 harness、实际隔离后端和 real API tests 全部 **NOT_RUN**。

中央共享研究通过独立分支与 PR 更新原选型状态及消费入口，保留初始候选比较和固定来源；项目细节仍以本仓为唯一维护位置。本次不合并、不发布、不启动付费测试。

### 同日补充：工程里程碑规划

新增 [C1–C7 工程 Capstone/Checkpoint](engineering-milestones.md)，将原生迁移账本与平台/交付路线关联，
明确阶段依赖、可操作验收、大检查点、工作量假设与真实 API 测试时点。这是 PROPOSED 规划，不表示任何新模块开工或通过测试。
本次补充仍只有文档；相对文件链接、whitespace、GitNexus 完整变更结果在提交前检查，未重跑实现/模型测试。

## 2026-11-28 C1 本地交互切片

本地 macOS arm64，Rust `1.99.1`、Bun `1.3.14`、OpenTUI core/react `0.8.0`、React `19.2.0`。Rust Host 运行独立进程，HTTP JSON 和 SSE 只走 loopback。Python PTY 驱动真实终端按键，并经独立 HTTP 客户端读取同一 Host 的运行结果与回执。模型请求数为零。

| 检查 | 实测范围 |
| --- | --- |
| Rust 全工作区 | `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked --offline -- -D warnings` 和 `cargo test --workspace --locked --offline` 通过。包括 8 项 Host 状态测试、5 项实际二进制 wire 测试、5 项既有 Ratatui 测试。 |
| 会话与传输 | 正常输入及回执、双审批、请求去重/冲突、Stop 接纳与终态、严格请求和鉴权、同 epoch 断线重订阅、游标缺口、8 条 SSE 满额仍能 Stop、重启后旧 scope 返回 `ResumeUnavailable`。 |
| Bun 客户端 | `bun test` 通过 3 项。验证 UTF-8/SSE 拆包、精确游标顺序与缺口，以及拒绝在代理环境中发送本地凭据。 |
| 实际 PTY | 中文/emoji 和 bracketed 多行粘贴不误提交。调整终端尺寸后验证批准/拒绝、Stop 和 detach 后重新接入原运行。独立客户端核对同一操作和回执。正常退出和 SIGTERM 均检查终端恢复。 |
| 首轮待补 | 首轮状态为 `IN_PROGRESS`，后续覆盖见下方。真实 Codex/Claude、PuPu 集成、持久恢复、实际 OS 隔离及发布流水线均为 `NOT_RUN`。 |

本次配对的 SHA-256 记录如下。

- `Cargo.lock` `baa41143fbd6f008d5178387ee02e8c72ac98506b7b56158cf52a04c89b15d7e`
- `apps/openbox-tui/bun.lock` `e7ceccc8208fdecd45a69946e8538c2a66d7379df6bb56146e8bab6f6c9e51d8`
- `target/debug/openbox-host` `61fbbedf8628e2908566057b7ec3c782451dcc45a4544c8327ab2f70699c7b12`

验收入口见 [Rust 状态测试](../apps/openbox-host/src/tests.rs)、[实际 wire 测试](../apps/openbox-host/tests/wire.rs)、[Bun 客户端测试](../apps/openbox-tui/test/client.test.js)和 [OpenTUI PTY 测试](../apps/openbox-tui/test/pty_smoke.py)。另经正常 launcher 入口验证启动、detach、重新接入、显式停止和终端模式归还。

## 2026-11-28 C1 版本绑定与过载验收

| 检查点 | 实际结果 |
| --- | --- |
| 原会话绑定 | 真实 Host 和两个不同 PTY 的 OpenTUI 同时执行。已有 A 停在原审批，新界面选到 B。旧界面继续批准 A，回执归原操作，B 保持等待直到自己的决定。跨会话引用、陈旧选择修订遭拒，回选原引擎也创建新会话。 |
| 慢读与缺口 | 保持一个不读取事件数据的 SSE 连接，并行提交 26 条 4 KiB 输入。独立连接仍可完成 Stop，停止后效果为零。重新订阅旧 cursor 收到 `CursorGap`，按快照恢复并核对原操作及独立回执。结果不推断每个平台的内核缓冲区饱和点。 |
| PTY 交互及诊断 | 新输出不会把浏览历史的视口推到底部，长 Unicode 草稿跨翻页和审批保持完整。Host 保留带 OSC/BEL/C1 的原文，显示流滤除控制序列。真实 Host 退出后显示连接失效，退出 TUI 时终端模式、备用屏幕和光标恢复。正常 launcher 用测试 shim 的 stderr 行验证诊断留在独立输出。 |
| 启动边界 | 实际私有 pipe 可正常传输启动记录。部分输出且写端仍存活时触发截止时间，提前 EOF 的截断记录遭拒。 |

在 macOS arm64 上，Rust 工作区格式/Cargo Clippy 与 22 项 Cargo 测试、3 项 Bun 测试、3 项 Python 启动测试、既有 PTY 冒烟及 5 项新增实装 PTY 回归通过。测试配对沿用首轮 Bun 和锁文件，Host binary SHA-256 为 `68a9c5640eba9fc4d3ca01a22e9930d95f5c042496ac1fc7d2b87a018cc5539c`。测试均为离线，模型请求数为零。

本阶段结束时 C1 为 `IN_PROGRESS`。Markdown 显示与渲染器异常恢复随后纳入下方独立验收。真实引擎、真实工具子进程和 C2 发布产物按后续阶段验收。

本轮新增 [真实 PTY 回归](../apps/openbox-tui/test/pty_regression.py)和 [启动记录测试](../apps/openbox-tui/test/launcher_test.py)。Rust 扩展用例见[状态测试](../apps/openbox-host/src/tests.rs)和 [wire 测试](../apps/openbox-host/tests/wire.rs)。

## 2026-11-28 G1 独立验收

Terra 实现后由 Sol 用同一 Rust Host 和 Bun/OpenTUI 配对独立验收。**C1 为 `VERIFIED`**，证据范围为 Darwin arm64（macOS 27.2、26B123）上的离线确定性 Host。Cargo fmt、Clippy、25 项 Rust、3 项 Bun、3 项 Python 启动测试和 9 个真实 PTY 场景均通过。模型请求数为零。

- 实际 TUI 渲染 Markdown，Host 保留原文。实际渲染帧异常后返回非零状态并恢复终端属性、备用屏幕和光标。此项覆盖可捕获的异常。
- 用真实 HTTP/PTY 验证丢失提交响应后按原 key 查询并核对单次效果、操作已完成后迟到 Stop 保留原回执、无效凭据无法订阅 SSE，以及 F7 选择第二条审批后允许和拒绝各自关联到原工具。
- 实际 Bun 进程载入 OpenTUI `core-darwin-arm64` 0.8.0 动态库。Bun 1.3.14、Rust 1.99.1、OpenTUI core/react/native 0.8.0、React 19.2.0；锁文件摘要同首轮。
- Host SHA-256 `68a9c5640eba9fc4d3ca01a22e9930d95f5c042496ac1fc7d2b87a018cc5539c`。OpenTUI 动态库 SHA-256 `84c5a1bd3434dbe9d840a5c69845b4cf865cd8ce3ba83796dc21009b8ce42515`。TUI 入口 SHA-256 `81543c15b2a03334741fbe573795abe624232a8d2e82627fbbcec0b8a2bc462c`。

证据入口为 [实际 wire 测试](../apps/openbox-host/tests/wire.rs)、[Markdown 和渲染异常 PTY](../apps/openbox-tui/test/pty_regression.py)及[独立双审批 PTY](../apps/openbox-tui/test/pty_g1_acceptance.py)。PTY 回归的 Python 入口未在编辑前完成 GitNexus 查询。事后查询为 UNKNOWN，已核对直接入口并实际运行全部用例。

AC-020 保持 `NOT_RUN`。AC-023 的结论限于已测的本地过载与终态条件。生产隔离、持久化恢复、其它平台、打包用户环境和真实提供商路径由后续阶段分别验收。

## 2026-11-28 C2 固定适配器离线初始化

Terra 实现 macOS arm64 离线探针，Sol 独立复验。`openbox-engine-probe` 使用 Rust ACP SDK 5.6.1 发出 ACP v1 `initialize`。候选来自固定发布并以摘要准入。探针剥离继承环境，用临时私有 HOME、工作目录及缓存目录验证启动。同一 macOS 网络拒绝规则先验证 IPv4、IPv6 及子进程连接。发送的 ACP 请求限于初始化，模型请求数为零。

| 固定候选 | 已校验的来源及 SHA-256 | 观察到的实际运行 |
| --- | --- | --- |
| Codex ACP 2.12.1 | 官方 npm [版本元数据](https://registry.npmjs.org/%40agentclientprotocol%2Fcodex-acp/2.12.1) 的 SHA-512 SRI 与实际归档匹配。归档 SHA-256 `eb0823ed12856193624dd1aeaf293f4fe63d4d44ef82666a35a4567923986cce`，JS 入口 `df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827`。 | 固定 JS 入口由显式提供的 Node 24.18.0 运行。本地 Node SHA-256 `ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a`。 |
| 原生 Codex 0.172.0 | [官方发布](https://github.com/openai/codex/releases/tag/rust-v0.172.0) 的 macOS arm64 归档 SHA-256 `bd121f8abd6b28b3fc476da04a348e25a83e89eda19d39107f68f8e966053092`，实际 CLI `f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6`。 | 三次均从独立进程采样观察到固定原生 CLI，由 adapter 在同一组启动。 |
| Claude ACP 0.113.0 | [官方发布](https://github.com/agentclientprotocol/claude-agent-acp/releases/tag/v0.113.0) 的 macOS arm64 独立包 SHA-256 `68064a101b35cb4b671861270909435c083fdcd35701043394d6e376b192b482`。Adapter `bf613014aa60443a256a2d8168544c02694f1015e09bbbd9c928955b331f63d9`，相邻 Claude CLI `4874591dc39bff1188921b82cbeb8a44e3a33b0f92c888b3d43639b9344101f7`。发布清单固定 SDK 0.3.331。 | 三次均观察到 adapter。相邻 CLI 经归档和安装文件校验，尚未观察到其实际执行。 |

首轮独立复验中，Codex 的进程组探测有一次返回 `EPERM`，探针拒绝通过。修正后在有期限的轮询中仅以 `ESRCH` 确认进程组消失，持续 `EPERM` 仍报失败。独立复验确认每种候选各 3 次初始化和进程组清理，未残留探针临时目录。已验证错误、缺失和相对 Node 路径的拒绝，以及持续 `EPERM` 的失败回归。Cargo fmt、Clippy、离线锁定构建及 28 项测试通过。该次真实运行的探针 SHA-256 为 `c5dca71ef446b53273ab147617c616d90fccfe6c74a00bfce9f6971e220042f7`。

此项验收限于离线初始化。认证方法是上游声明，真实登录、系统钥匙串访问、会话、模型工具闭环、实际权限、逃离进程组的后代、PuPu 与发行物暂未验收。AC-020 与 AC-024–025 的其它范围保持 `NOT_RUN`。

### 固定归档的独立暂存复验

Sol 以[暂存脚本](../apps/openbox-engine-probe/stage_candidates.py)从现有归档离线生成新目录，逐一独立复核 7 个文件的长度和 SHA-256。原目录权限为 `0700`。向同一目标重复暂存返回失败，且目录 inode、文件摘要保持一致。4 项 Python 测试通过，失败后未留暂存目录。

以新目录和显式给定的同一 Node 重跑两套实际探针，均通过网络拒绝检查、ACP v1 初始化与进程组清理。该次探针 SHA-256 为 `3f25f614da40e6f681010d396fa699b791512712d51e2309487e4aa31094188c`。本次没有认证、会话或模型请求。`--download` 分支只审阅源码，签名与远程安装流程保持 `NOT_RUN`。

### 原生 Codex App Server 与本地资格路由

Sol 独立从固定 Codex 0.172.0 二进制启动 `app-server`，按固定 [App Server 版本合同](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/app-server/README.md)完成 `initialize` 和 `initialized`。观察到实际二进制及其进程组，返回 `unix/macos` 并确认进程组和私有临时目录消失。探针只收一帧有大小及时间上限的响应，拒绝响应内重复字段、冲突的结果/错误、错误关联 ID 及意外的工作目录身份。未检查随后出现的第二帧。该次探针 SHA-256 为 `fe4a5130e49c0409f536469f5b7cda40fd69357aeb237c66ad6a6a06cf54d6c4`，5 项探针测试通过。经共同 Host 接口验证异协议的操作、审批及取消仍待执行。

Sol 独立复核内存路由的 4 项测试。平台、Host 合同、认证、权限、状态及引擎资格均按精确组合匹配。灰度分组由调用方提供，同一策略下的 bucket 边界可重现，新路由不改变原运行的组合。没有资格或已撤回的灰度目标会使该策略拒绝选择，需显式改指仍合格的目标。恢复沿用原组合并复查资格；显式回退只解析未来使用的目标，没有重做已派发任务的入口。路由尚未接入 Host 正常启动流程，也未验证可信资格输入、签名元数据、持久化或可写状态迁移。

### 官方 Node 闭包与自动候选命令

暂存工具的 `--include-node` 从 [Node 24.18.0 macOS arm64 官方归档](https://nodejs.org/download/release/v24.18.0/) 只提取固定 Node 二进制和对应许可文件。归档 SHA-256 为 `4477b9f78efb77744cf5eb57a0e9594dba66466b38b4e93fa9f35cb907a095a6`，实际二进制 SHA-256 `ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a`。Terra 验证本地归档和官方下载两条暂存路径。Sol 从下载生成的全新闭包独立运行[候选命令](../apps/openbox-engine-probe/offline_gate.py)，三个固定入口逐项返回 `initialized_offline`，7 项 Python 测试通过，缺产物或探针、相对路径均失败。模型请求数为零。

[候选 CI](../.github/workflows/engine-candidate.yml) 对触及产物及探针的 PR 执行相同命令，配置已本地解析，GitHub runner 尚未执行。固定摘要校验与这次初始化不构成上游签名验收。候选命令在正常返回时由探针验证清理，外层强制超时或 runner 取消时的进程组清理尚未验收。

独立探针增加信号收尾，候选命令超时后先 TERM，再等 30 秒，最后才强杀直接子进程。Sol 用模拟子进程验证超时序列，再用真实配对暂停实际 Node/ACP 进程，给独立探针发 TERM。探针报告中断并退出，独立观测确认该用户态进程组及相应临时目录消失。复跑三项候选初始化保持通过，7 项 Rust 探针测试和 8 项 Python 暂存/候选测试通过。实际探针 SHA-256 `3e7c3ceb093cccc872dab4923e688f703144c44e18796b54672072169d0b1b67`。直接终止 Python 命令或 runner、探针 SIGKILL、主动逃离进程组和持续 I/O 阻塞保持待验。

### Host 诊断与受控 SIGTERM

用独立构建的 feature Host 和真实 OpenTUI，Sol 复验 opt-in 诊断只显示已初始化或不可用，并保留原确定性 fixture 的执行、审批、回执。缺失目录的诊断只返回类型状态。默认 Host 继续使用原确定性会话。26 项 feature Rust 测试和全部 9 个 C1 PTY 场景通过。并行运行时旧 Unicode 草稿视觉断言首次超时，隔离复跑通过。

在[受控中断测试](../apps/openbox-tui/test/controlled_diagnostic_signal.py)中，Sol 独立识别固定 Node/ACP 的实际进程组，确认已暂停后发 SIGTERM。Host 等当前探针收尾并退出，启动 pipe 无 bootstrap，原组与私有临时目录消失，采样期未看到后续 Claude 启动。暂停时尚未观察到原生 Codex 子进程。静态检查覆盖 SIGINT 的同一分支。主进程 SIGKILL、逃离进程组的后代及清理控制失败时的报告保持待验。

此次 feature Host SHA-256 `37e7ec3304c2ea66f47e562e195d47d511dd3910bda4eee0c60559e49a52fa79`，默认 Host SHA-256 `d13a3d31cf9df77bd3d870e06d85a948fb66a46891d848a01318c42cdb63ed8e`。

### Question 与 Permission

Terra 增加确定性提问场景和独立命令，Sol 经实际 HTTP/SSE 验证同答重试返回首次回执、错误选择或修订遭拒、Stop 后旧答案不生效。提问步骤没有审批可答；回答后能独立批准或拒绝。实际终端先修正了不同文字行叠在同一行的布局问题，再用[真实 PTY](../apps/openbox-tui/test/pty_questions.py)验证 F3 无待审批、F8 选 Details、F9 回答、F4 拒绝及 F5 停止另一条待回答操作。两条用例的工具效果均为零。默认及 feature 各用一份实际构建跑过此 PTY，Rust 分别通过 27 和 29 项测试，Bun 4 项、launcher 3 项，旧 C1 PTY 9 项通过。旧 Unicode 草稿视觉断言在并行时有一次超时，隔离复跑通过。

验收 TUI SHA-256 `ec9bcf5b968f83b4ec1cb25b1e848715fa2e2f02478ec295492f41a06a50d2e8`，默认 Host `423d201b8e55b1dc8169d6d17e9aab389a3e5702c6f32a7b2916f2ee89db410a`，feature Host `38824514a573a57e765524e36adcf4e85327b683ecc91125614af2ff60424823`。此项为同一 Host 生命周期内本地交互与回执。模型请求数为零。

### 干净 Linux 来宾的 Claude ACP 会话准备

固定 [Claude ACP 0.113.0 Linux arm64 musl 发行包](https://github.com/agentclientprotocol/claude-agent-acp/releases/tag/v0.113.0)，归档 SHA-256 `1d0bc41870ea7eab5cd1c0d499143fc6ee8a47bdfa59cad0daf467166c32a04f`。Adapter 和相邻 CLI 的 SHA-256 分别为 `c8fc9c46ab100d1d0a9bca9fc6e9b331a36eee6e29d969f609ac6a1a94a64d6d` 和 `36bd0de0054eb2deff83d62b883e342a443aa3a82d030ec80dc7f9554df2a8d1`。首次最小来宾缺 `libstdc++.so.6`。通过固定 ISO 所含 Alpine key 验证官方索引，以及 `libgcc` / `libstdc++` 15.2.0-r2 的包签名与内容，补齐依赖并修复适配器早退时等待空 FIFO 的问题。

Sol 从同一冻结 initrd（SHA-256 `3add6c4826a4db5f5ad41faced64921e203bbe15326f22eaecb133555631207a`）独立启动来宾。VM 只有串口、2 vCPU、2048 MiB，来宾只看到 `lo`，无任何宿主共享。适配器的 ACP v1 `initialize` 返回正确身份；发送一次 `session/new`（私有空 cwd、空 MCP），在两条通知后收到关联 ID 的会话结果，观察到相邻 Claude CLI。来宾关机后确认 vfkit 进程组已消失。独立串口记录 SHA-256 `c0b7c0fd6a2fc5242e0dbd22a039f3ae14fe5d4ad6a3c0d648ace8bda6787715`。

`SessionOpened` 仅覆盖该 Linux 来宾中的会话创建。账户资格、跨重启恢复、模型流、工具与 MCP，以及同一操作在 macOS 上的消费者验收仍待验证。本实验发送的模型请求为零。

### 干净 Linux 来宾的 Codex ACP 登录前分支

固定 [Codex 0.172.0 Linux arm64 musl CLI](https://github.com/openai/codex/releases/tag/rust-v0.172.0) 和 Codex ACP 2.12.1，使用 [Bun 1.3.14 Linux arm64 musl](https://github.com/oven-sh/bun/releases/tag/bun-v1.3.14) 探索可替换运行时。实际 CLI SHA-256 `28c24ad7fb3bf29c95cd66a12e72d2219f06170efefae8b02002ceb50e2866b9`，Bun SHA-256 `16ffe0b455768ddb0ccc61869624a43c4b9638d4112eb65afe309ca3b9205b2d`。证据按这份实验配对记录，npm 包的标准 Node 启动另沿前述 macOS 离线 gate 验证。

Sol 使用冻结 initrd（SHA-256 `5783357c201845d269757c68c458190fd17dddd009c08f3faee1d9024074538e`）独立启动，同样只接串口，2 vCPU 和 2048 MiB。实际 ACP 返回初始化身份，观察到固定原生 Codex 子进程。私有空账号环境的单次 `session/new` 在两条通知后返回关联响应 `AuthRequired`，错误码 `-32000`。未发送认证、提示词或工具请求。来宾关机后原 vfkit 进程组消失。独立串口记录 SHA-256 `343d575b002c989e0d647139e77327d9858f2348bf3a63cf043b6cdd3c8716a6`。

[可复跑命令](../apps/openbox-box-probe/engine_readiness.py)使用固定本地资产和新私有目录，重新校验实际打包字节。Sol 分别独立重跑两种固定来宾，观察到预期 `SessionOpened` / `AuthRequired`、实际引擎子进程、有序的来宾见证、仅 `lo`、宿主见证文件不可见，确认各自进程组及临时目录回收。最终实现 SHA-256 `b73316de80aaa7d108e8e088ba20a0da5c472af86a2630903deb683e0777e9a4`。两个当次 initrd 的 SHA-256 分别为 `80aafa230c553d14293e90c90d0855e11d858acb57bbf1e6ce6fd4e6e685ceec` 和 `d1fa1cf2116e2d89466ba4a5d3fff0e08f585bf1f8017283cf58ee5f2c4889bd`，各次动态见证保证与其运行实例关联。5 项脚本测试及 1 项实际缺资产负例通过。

## 2026-11-28 C3 本地虚拟机实验

在 macOS arm64 上试验固定 [vfkit 0.6.4](https://github.com/crc-org/vfkit/releases/tag/v0.6.4) 和 [Alpine 3.23.8 ARM64 virt ISO](https://dl-cdn.alpinelinux.org/alpine/v3.23/releases/aarch64/)。vfkit 单进程可直接执行，下载 66,431,936 字节，SHA-256 `0ed83fc8ca7aa708598835480dba1362406aa7cd1dab3b27464eb76327d9652d`。本机 `codesign --verify --strict` 校验通过，签发主体为 Red Hat。ISO 94,756,864 字节，SHA-256 `a7a629b626a7bb9e72590b5ff37261aea99cf3fa5ddd395ca4681f15465a6f94` 与 Alpine 校验文件一致；固定位点解压后的 ARM64 kernel SHA-256 `acb635444e1e736363865c903225e739010ad79e1db51caa17b8f6aa363124a6`。当前评估涵盖固定产物实测，正式分发和 notarization 暂未验收。

[基础 VM 实验](../apps/openbox-box-probe/lab.py)装配最小 Linux initramfs，不装网络设备或宿主挂载。真实来宾经 Virtio 串口报告唯一的 `lo`，无 IPv4 路由、IPv6 路由仅回环，宿主合成文件不可见，观察到 2 vCPU 及 `220532` KiB 可用内存，随后正常关机。该内存数为来宾观测，资源上限、共享目录、真实凭据和应用进程隔离仍需验收。[只读块设备实验](../apps/openbox-box-probe/readonly_block.py)单独明确启用 vfkit 的设备只读选项，并在来宾读取及写入负例后核对原宿主摘要。

Sol 从冻结的脚本分别复验真实基础 VM 和带显式 `virtio-blk,readonly` 的 VM。独立采样确认实际 vfkit 进程和参数，退出后未发现进程组或临时目录残留。只读实验在串口报告正确 nonce、`RO=1` 和写入被拒，独立读取 4096 字节宿主块镜像得到前后相同的 SHA-256 `0a7d6aaf1a7b6c73ab72ca69bf7d2270d875bad40af5db2aba2377364420378d`。基础脚本 SHA-256 `c8e83c860bbba50cc2116369d37f852c1f50116251763cf663decb0f798932a3`，只读脚本 `5a2c3533796cdd93c574150fe8b082a2697b4f1ce0f2d4a34256d9c4437cc778`。7 项测试通过，包括畸形见证、无效内存范围以及给受控测试子进程发送可捕获信号。真实 VM 中断、进程创建与等待之间的信号窗口、宿主崩溃和系统级资源回收尚待测试。

处理见证问题时，`parse_witness` 和 Python `main` 的 GitNexus 检查在修改后补做，结果为 UNKNOWN。实际调用链按源码核对，随后在上述配置独立复跑。模型请求数为零。

### 被动 Callable

[SHA-256 Callable](../apps/openbox-box-probe/sha256_callable.py)通过只读块设备把调用输入传给同一固定 VM。来宾从规定偏移读取给定长度的字节，计算摘要并回传原 request ID；宿主另算摘要、核对来宾见证及输入块未变，返回结构化回执。fixture revision 1 的定义 SHA-256 为 `27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726`。

Sol 从冻结版本执行独立 CLI 调用。空字节和 4096 字节二进制摘要分别为 `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` 和 `c8f5d0341d54d951a71b136e6e2afcb14d11ed8489a7ae126a8fee0df6ecf193`；原 ID、来宾结果、前后块摘要及进程清理逐一核对。原只读实验回归通过，11 项 Python 测试及 7 个实际失败请求通过，错误请求在 VM 产物被访问前遭拒。本次 Callable 入口 SHA-256 为 `593178f7521e7960442543e6b01fd20521ad0d81988535c70e19889cc73724a1`，运行器为 `29153f478ac563f4260af8c0ce03253331df19cc47d2fa925878ffca4611a080`。

结论限于同一有界本地调用与单次结果。输入字节有上限，读取到 EOF 仍依赖调用方。签名授权、实际 Host/Builder 消费、持久回执、恢复及带外部效果的 Tool 仍按 BC-014–017 验收。

### MCP stdio 消费

[独立 MCP 实验](../apps/openbox-box-probe/mcp/Cargo.toml) 使用 [官方 rmcp 3.12.0](https://github.com/modelcontextprotocol/rust-sdk/releases/tag/rmcp-v3.12.0)。服务启动者指定固定 vfkit 与 ISO；MCP 参数仅为业务请求 ID、固定 fixture 摘要和 base64 数据。服务将输入交给同一个有界 Callable，经真实只读块和来宾处理后核对结果身份。根 Rust workspace 与默认 Host 无需加载这份实验依赖。

Sol 从独立构建以官方 rmcp client 对真实 stdio 服务验证 `tools/list` 和 `tools/call`。空输入、6 字节二进制及 4096 字节输入的三次成功调用均校对原 ID 和结果，并观察到三组实际 VM，完成后原组消失。无效 ID、额外字段、超限和缺资产走失败路径，故障结果未回显本地路径、原始诊断或测试标记。两项真实集成测试通过，fixture 摘要与直接 CLI 一致。锁文件 SHA-256 `1b7fd5d4709a3b3185411e03b8e459790a7d1133b962ccbd447c319c5b9e121c`。该实验覆盖本地顺序调用；产品级输入帧限额、在途断连/取消、独立安装及 Host/Builder 集成仍须验证。

复验后的服务以 `python3 -E -S -B` 启动固定脚本，回执采用严格类型校验。重复、缺失、额外字段、错配身份和超长回执均被拒绝。Sol 独立通过 1 项回执单测及 2 项真实集成，并观察到三个 VM 进程组在请求结算后消失。最终实验服务 SHA-256 `67f3c0b368050cf1c65c1cf77fab31ec7b2878b42866a2a52574045f46ff7fd6`。

最终从仓库根运行 C3 Python discover，修正子进程从当前目录查找实验模块的问题后，独立通过 17 项。根 Rust workspace 全 feature 通过 41 项测试、格式和 Clippy；macOS 暂存/探针 Python 8 项、Bun 4 项、launcher 3 项均通过。两套引擎的真实认证和模型请求数均为零。

## 2026-11-28 C3 双实例隔离与生命周期

[双实例实验](../apps/openbox-box-probe/isolation_lab.py)只接受固定的离线隔离要求。Sol 用七个不支持的实际请求验证，错误要求会在访问执行资产前被拒绝。4 项定向测试及仓库根目录 21 项 Python 测试通过。

Sol 实地观察两个重叠运行的 vfkit 进程、独立的来宾 writer，以及两台来宾对同一 4096 字节合成块的只读访问。两边各自读回私有状态，均看不到对方状态或宿主见证文件。来宾写块失败，独立读取宿主输入得到相同的前后 SHA-256 `e9f9ae88b51bab2213d9561fdeaf05be7d8572e83bc78ed517bfaf915c6acccd`。两台各观察到 2 vCPU、`220532` KiB 可用内存、仅回环接口和到测试地址的路由不可达。路由检查未发送数据包。

另用两台独立来宾验证 Host 取消信号和超时兜底，均在发信号前观察到实际来宾子进程。实测宿主进程组及临时目录均回收；来宾子进程清理仍记 `Unknown`。首轮 CLI 出现一次 `PermissionError`，直接重跑及独立观察复跑均通过，错误来源未重现。被冻结的实现 SHA-256 为 `d60f45e0ac81baa10f40ac9cb98dce23b653c0d9a5a396104333e7bff288b5fe`。该验证范围为两个合成实例，不涉及产品用户身份、宿主目录共享或全局资源保证。

[正常停止实验](../apps/openbox-box-probe/graceful_stop.py)以独立私有 PTY 发固定、带 nonce 的 Stop 帧，内核日志走另一条串口。Sol 独立观察来宾报告相同的子进程 ID，确认已等待并回收该进程后 VM 才退出。另一台 VM 在目标退出后仍活着，随后完成自己的运行。两组宿主进程和临时目录回收。独立错误 nonce 测试中，目标没有返回清理成功，调用以失败结束。实现 SHA-256 `a60abf595951972a3b34ff4559faed86f28472e51f7e0fcb0853ec323e2d8b19`。

[可写状态配额实验](../apps/openbox-box-probe/tmpfs_quota.py)在来宾配置 16 KiB `tmpfs`。Sol 实测可用量从 16 KiB 降至 0，额外写入返回 `ENOSPC`，完成后进程组和临时目录回收。该配额仅针对合成来宾的这一挂载点。实际配额实现 SHA-256 `8c615daeb0d07ec66446c16de844720117b3d96183504e71450dc178a33ca824`。本轮总计 26 项仓库根目录 Python 测试通过。

## 2026-11-28 C2 实际 Host 离线引擎接口

先以一次性准备 worker 验证同一个守卫下的 `/v1/engine-control`。Sol 用独立构建的 Host（SHA-256 `6149bc4cbb4b0f0f1abcea86787f4fb15c0241d65a43c37e6365acb009ed5d42`）发出实际 HTTP 请求，分别观察到固定 Claude 和 Codex 来宾进程和不同准入结果 `session_observed_closed`、`auth_required`。两台只接串口，分别回收。测试通过请求键重放、冲突、epoch 校验、容量和缺资产路径。额外实际负例覆盖缺 bearer、非法 Origin/Host、路径覆写、任意 prompt/认证命令、未知引擎、无效 ID/版本及查询字符串。未准入请求没有操作记录。

在实际 vfkit 进程组已经启动后另发 Stop，独立观察接受 `cancel_requested`，随后 Host 保守结算 `unknown`，原请求保留且额外启动被拒。独立检查确认该次进程组和临时目录回收。一次性实现 SHA-256 `be63e355e3188ac57d19ba67a2089b6ef391b158a30209ff4e512be6d8f11189`。该轮 28 项 Host 测试复跑通过，首次冷启动时有一项外部 Python 等待断言过早超时。驻留会话另验。

### 同一接口的驻留会话与受控关闭

Host 通过固定 [驻留 worker](../apps/openbox-box-probe/retained_worker.py) 启动同一隔离来宾。来宾内核日志单走 `/dev/hvc0`，私有控制通道 `/dev/hvc1` 使用进程持有的 PTY。`vfkit` 的 stdio 设备直接接 pipe 会报 ioctl 错，实际运行使用独立 PTY。worker 只接受 `status` 和 `close`，原生会话 ID 不离开来宾。Host 从首次关联的存活检查确认 Claude `session_open`，约每 5 秒更新存活见证，开放后 60 秒主动关闭。`status_revision` 对应最近一次确认。Stop 先结束驻留资格，等 worker 确认 VM 与进程组退出、正常回收后才结算 `closed`。这里的关闭是停止并回收工作进程，不是 ACP 原生会话恢复或排空协议。

Sol 用独立 Host binary（SHA-256 `a961a008f1cd8644fa699775acca022d4f81bc8002a195963bf1a15813c95e84`）故意丢弃提交响应。另一连接查询并按同 key 重放时拿到同一个尝试，观察到仅一个实际 Claude 来宾，跨连接存活修订增长，Stop 后结果稳定且无残留进程组或临时目录。固定 Codex 实际返回 `auth_required`，在 VM 回收后结算；启动中的实际 Claude VM 收到 Stop 时返回 `unknown`，当前 epoch 拒绝新的准入。独立私有通道负例也验证无效控制命令失败并收尾。引用源码 [Host 调度](../apps/openbox-host/src/engine_control.rs)及[实际 HTTP 验收脚本](../apps/openbox-host/tests/engine_control_offline.py)。

Sol 另在实际驻留 Claude 会话期间向 Host 发 SIGTERM。Host 正常退出，独立检查确认已识别的 worker、VM 进程组及临时目录均消失，stdout 只有启动记录。这项检查覆盖退出和已观察到的资源；退出后的操作回执查询仍待验。四个观察到的 Host VM 使用 2 vCPU、2048 MiB 和两条专用虚拟串口，无网卡、共享目录、附加磁盘或 REST。首次编写 SIGTERM 测试时 `/tmp` 与 `/private/tmp` 的路径别名导致进程观察失败，改为比较规范路径后，以独立观察确认。最终独立 Host 测试 29 项；根工作区全 feature 43 项，Box Python 26 项、引擎候选 Python 8 项、Bun 4 项、launcher 3 项及 3 个真实 PTY 回归通过。

另在独立 scratch 来宾用明确配置的本地 fixture provider 验证 Codex 可建会话、保持原适配器并关闭。该实验没有启动 HTTP 服务，未发提示词或模型请求。默认 Host 的未登录 Codex 仍按 `AuthRequired` 结算，真实厂商认证及模型调用保持零。

选型权衡见 [vfkit 固定版本文档](https://github.com/crc-org/vfkit/blob/v0.6.4/doc/usage.md)和 [Apple container 固定版本启动源码](https://github.com/apple/container/blob/1.7.1/Sources/ContainerCommands/System/SystemStart.swift)。`vfkit` 接管单 VM 和设备，OpenBox 仍负责来宾环境、固定产物、权限与工具合同。Apple container 提供更完整的 OCI 交付和镜像管理，当前启动固定注册 `com.apple.container.apiserver`，不同数据目录会共用同一启动服务身份。本地 Docker CLI 有安装，daemon 在验收时不可用。两者都没有启动共享服务。

## 2026-11-28 CP2.2 PuPu 首条离线闭环

**限定桌面场景通过。** Terra 实现，实际 Electron 聊天以 Computer Use 操作，Sol 独立核对 journal、进程导入与工具回执。没有登录，也没有发送真实模型请求。Codex 使用临时私有 `CODEX_HOME`，Seatbelt 限制为本地回环模型端点。实际 Codex 0.172.0 原生 App Server 接收确定性 Responses fixture，通过 `item/tool/call` 触发开发用 OpenBox 审批。允许后由真实 rmcp 服务调用 C3 只读来宾 SHA-256 Callable。此处审批由 OpenBox 执行，产品 ACP 及 CLI 原生权限另验。 [离线桥源码](../apps/openbox-offline-fixture/host.py)

| 检查 | 实测 |
| --- | --- |
| 待审批恢复 | 真实聊天出现 `sha256_bytes` 待审批。退出 Electron 和 Unchain sidecar，再打开同一 chat，恢复原运行并显示「Allow once」「Deny」。 |
| 真实工具 | 点「Allow once」后，聊天出现真实完成回执。独立计算 `abc` 的 SHA-256，与来宾结果 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad` 相同。 |
| 历史和续聊 | Unchain 按序保存用户输入、原生绑定、工具请求、批准、回执和助理回复共六条记录。再次完全退出，重开后可看原内容。第二回合以新 attempt 续用原生 thread `01a22587-7857-7b22-94d6-117fe55b9226`，同一 chat 累计九条记录，首六条原文与摘要逐条一致。 |
| 拒绝及旧响应 | 另一条聊天点「Deny」，留下拒绝决定和 `denied` 回执，未出现 SHA-256 结果。用原审批键补发允许及错 chat 查询均收到 HTTP 400。 |

**实际配对 `MATCH`。** PuPu 工作树 `codex/openbox-pupu-offline` 基于 `176d77d9`，包含本轮未提交实现。开发 Electron 与 sidecar 先后使用 PID `25944/26235`、`29024/29317` 和 `29708/29999`。各 sidecar 实际导入的 `unchain/__init__.py`、`unchain/runtime/runtime_protocol.py`、`unchain/persistence/sqlite_v2.py` 均来自同一隔离 wheel 安装目录。Unchain 源 `9af29599b4e93f36eb2b93fefd1abb51907dfff9`，一次构建的 wheel SHA-256 `a1e2b056b6ad7c93f6767b0fe57c30ff4c8468ea8548dc635e0846805ae6ada6`，实际 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。Sol 逐一比对 390 个 wheel 模块文件，无差异。离线桥 SHA-256 `a483941ecb3b03300a6f66014c616d6a8cbeb5b4a4197c0eecb640bb59078e1a`，Codex 可执行摘要 `f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6`。Host 进程 `25077` 跨两次 PuPu 退出持续运行。

首次桌面验收暴露 Unchain 把同一 run 下的多个事件当成同一个写入操作，以及工具卡缺少可交互状态。修正后，以新的隔离 profile 复验。实际 wheel 上 3 项侧车测试通过，PuPu 两个定向测试套件共 21 项通过。Host 冷恢复、产品历史统一持久层、完整多窗口审批隔离、Claude、跨引擎交接及正式打包组合仍待验收。C2 保持 `IN_PROGRESS`。

## 2026-11-28 PuPu 冷重启与双 ACP 离线闭环

Terra 实现，Computer Use 操作实际 PuPu，Sol 独立复验固定 CLI、适配器、工具回执、原生会话及 Unchain journal。三条路线各用独立的开发 profile 和私有 Host 状态，模型 HTTP 流量仅到本地脚本 fixture。没有账号登录或厂商模型 API 请求。审批结果和回执从实际进程读取。[离线 ACP Host](../apps/openbox-offline-fixture/acp_host.py)

| 场景 | 实际进程与结果 |
| --- | --- |
| 原生 Codex 冷恢复 | PuPu/sidecar `55583/55876` → `64084/64477`，Host/CLI `54127/54634` → `62585/62865`。所有旧进程退出后重开，首轮六条 Unchain 记录逐条相同。第二轮为新 attempt，原生 thread 仍为 `01a225b4-d5ca-7382-b784-364961f27b74`。另在独立 Host 测试验证新版 fixture 的新一轮工具审批。 |
| Codex ACP 2.12.1 / Codex 0.172.0 | PuPu/sidecar `86724/87295` → `87984/88275`，Host/ACP/CLI `86089/86388/86389` → `87698/87978/87979`。真实 `session/request_permission` 显示「Allow once」与「Deny」。首轮允许并返回真实 MCP SHA-256。全进程重启后，ACP 加载同一 thread `01a225bb-baa6-7881-9a58-fd67f42949b3`，新 attempt 和新审批均有独立 ID。拒绝后没有第二份执行回执，原生记录明确为用户取消 MCP 调用。两轮 native `turn_context` 均为 `read-only` 和 `on-request`。 |
| Claude ACP 0.113.0 / Claude Code 2.1.331 | PuPu/sidecar `79144/80090` → `84547/85119`，Host/ACP/CLI `77965/78253/81249` → `84255/84535/85443`。Claude 切到 `default`，首轮从真实 MCP 返回匹配请求 ID 的 SHA-256 回执。全进程重启后仍使用 `4efeb8ae-3e04-4183-9499-93d4cdd99e0e`。第二轮在 PuPu 拒绝了新审批，无第二份执行回执。 |

两套 ACP 的首轮都通过同一 rmcp/vfkit 只读 Callable 计算 `abc`，独立复核摘要 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`。重启后，两条聊天的前六条 Unchain 记录原文和事件摘要逐条一致。Sol 同时通过实机 Host 负例验证损坏 transcript 拒绝续接、重启前未结算审批进入 `Unknown`、旧审批被拒、原操作未重新派发。Codex 默认 Auto review 另有拒绝证据，本地分类 fixture 未识别其计划输入并返回拒绝。该 operation 未重派。用户审批闭环用新会话和上游标准只读人工审批模式，每次新建或加载时重新设定并回读。 [固定版 Codex 权限模式](https://github.com/agentclientprotocol/codex-acp/blob/v2.12.1/src/AgentMode.ts#L45)

**实际配对 `MATCH`。** PuPu `codex/openbox-pupu-offline` 基于 `176d77d9` 的隔离工作树。六个实际 sidecar 导入路径都指向同一 wheel 安装的 `unchain/__init__.py`、`unchain/runtime/runtime_protocol.py`、`unchain/persistence/sqlite_v2.py`。Sol 与 retained wheel 三个模块逐字节比对。Unchain 源 `9af29599b4e93f36eb2b93fefd1abb51907dfff9`，wheel SHA-256 `a1e2b056b6ad7c93f6767b0fe57c30ff4c8468ea8548dc635e0846805ae6ada6`，实际 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。固定 ACP 入口 SHA-256，Codex 为 `df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827`，Claude 为 `bf613014aa60443a256a2d8168544c02694f1015e09bbbd9c928955b331f63d9`。实际 CLI SHA-256，Codex 为 `f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6`，Claude 为 `4874591dc39bff1188921b82cbeb8a44e3a33b0f92c888b3d43639b9344101f7`。

31 项定向 Python 与 PuPu 界面检查通过，Rust workspace 格式、Clippy 及 41 项测试通过。AC-032/033 为验证通过的离线路径。正式 Rust Host 接入口、生产权限隔离、订阅、真实模型及跨引擎历史移交仍需分别验收。C2 保持 `IN_PROGRESS`。

## 2026-11-28 Rust Host 双 ACP 桌面冷恢复

Terra 实现，Computer Use 操作实际 PuPu，Sol 使用同一份冻结 `openbox-host` 二进制独立跑 HTTP 探针并核对桌面 journal 和 CLI 原生记录。PuPu 直接消费 Rust bootstrap `{endpoint,token}`，连接正式宿主的回环鉴权入口。Rust 宿主管真实 ACP 进程、会话、原生审批、MCP 回执和持久恢复。测试中的 Python 模型 fixture 在独立进程，仅提供回环 `/v1/responses` 或 `/v1/messages` 脚本响应。模型端点日志观察到的对端全部为 `127.0.0.1`。零登录，零真实模型 API 请求。[Rust 路由](../apps/openbox-host/src/transport.rs) · [ACP 会话](../apps/openbox-host/src/acp_sessions.rs)

| 产物配对 | 实地冷重启结果 |
| --- | --- |
| Codex ACP 2.12.1 / Codex 0.172.0 | PuPu/sidecar `31067/31378` → `32092/32385`。Rust Host/ACP/CLI `30565/30870/30872` → `31790/32076/32077`。点「允许一次」得到匹配的 SHA-256 回执。重开后新 attempt 复用原生 thread `01a225f0-d605-7c31-acf1-6afc86a7b902`，重新审批时点「拒绝」，无第二份执行回执。原生记录两轮均为 `read-only` 和 `on-request`。 |
| Claude ACP 0.113.0 / Claude Code 2.1.331 | PuPu/sidecar `33079/33371` → `34039/34330`。Rust Host/ACP/CLI `32782/33065/33389` → `33744/34029/34359`。点「允许一次」得到匹配的 SHA-256 回执。重开后 CLI 实际使用 `--resume=09f237a5-a899-44fc-845f-d2e519077a1e`，新审批被拒，无第二份执行回执。两轮原生记录为 `default`。 |

两条路径都核对所有旧进程退出，Host 启动重新生成 token。每条聊天重开后的前六条 Unchain 记录逐条相同，共十一条记录，并有独立 attempt、审批和 MCP 请求标识。Sol 核对批准的实际 `abc` 摘要为 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`。实际 HTTP 负例覆盖默认关闭、错误授权、未知参数、错聊天、重复与冲突提交、过期与重复审批。未结算时重启将原操作标为 `Unknown`，没有回执，旧审批和该聊天的新派发都被拒绝。

**实际配对 `MATCH`。** 冻结 Rust Host 二进制 SHA-256 `1ed21d0c0f2cc18b89bdb824aeb98075da834c442dd5bbf3782e3ab83bd2def4`，ACP/CLI 入口沿用前节锁定产物。PuPu `codex/openbox-pupu-offline` 基于 `176d77d9a5b3cf55b580ca423ec9d4ed8f38946f`，包含 Rust bootstrap 消费改动。四个实际 sidecar 的 `unchain/__init__.py`、`unchain/runtime/runtime_protocol.py` 和 `unchain/persistence/sqlite_v2.py` 都来自隔离安装，与留存 wheel 逐字节匹配。wheel SHA-256 `a1e2b056b6ad7c93f6767b0fe57c30ff4c8468ea8548dc635e0846805ae6ada6`，实际 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。

Rust workspace 格式、Clippy 及 45 项测试通过，PuPu 的 17 项 Electron、24 项 UI、3 项 sidecar 定向检查通过。本轮证据适用于 macOS arm64 的 `--offline-acp`，该入口默认关闭。账号连接、模型服务、完整 Box 权限和打包分发分别验收，未纳入此次结果。

## 2026-11-29 PuPu 安装版双 ACP 离线验收

**AC-037–039 本地安装版 VERIFIED。** Terra 实现打包与工具资源修复，Sol 独立核对安装内容、实际进程、Unchain 与原生会话。PuPu 0.1.13 macOS arm64 本地 QA DMG SHA-256 为 `68fe279a170d43d8feae97b2fe58774e225ebfce208bf7a054a108d6572811f8`。镜像以只读方式挂载，应用复制到空目录后卸载镜像。验收在本机 macOS 27.2 分别使用全新的 Codex 与 Claude PuPu profile、HOME 和最小环境。顶层 ad hoc 签名验证通过，生产签名、公证及另一台干净机器未验证。

| 已安装引擎 | PuPu / frozen sidecar | Rust Host / ACP / CLI | 实测 |
| --- | --- | --- | --- |
| Codex ACP 2.12.1 / Codex CLI 0.172.0 | `5469/6048` → `6990/7285` | `6498/6512/6514` → `11768/11775/11776` | 聊天允许一次后收到真实 MCP SHA-256 回执。退出全部进程，重开原聊天，新 attempt 复用 native thread `01a2285d-c6da-7fc1-a4c5-0ddf8b3a3bb2`。拒绝新审批后，原生记录显示用户取消 MCP，无第二份执行回执。两轮原生权限为 `read-only` / `on-request`。 |
| Claude ACP 0.113.0 / Claude Code 2.1.331 | `12120/12415` → `15897/16197` | `13979/13991/13993` → `16611/16629/16634` | 首轮允许并收到相同真实 SHA-256 回执。全进程重启后原生会话仍为 `ee1597db-6a08-4264-99c9-c8661d6196fa`。对新审批选择拒绝，原生结果记录用户拒绝，无第二份执行回执。两轮均为 `default`。 |

两套引擎的只读 VM 工具由安装路径内的 rmcp、MCP Python 与 vfkit 实际执行，`abc` 结果为 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`。首个候选的工具代码指向开发工作树。修正后的 MCP 入口通过安装路径解析四个相邻模块并使用包内 Python，MCP SHA-256 为 `5d4525c9e650074ac735f21bb79d7723d6e3b43c8989a54f015ee71d0032472f`。Sol 独立执行同一打包 MCP/VM，并核对该路径和全部 13 项清单文件摘要。实际 Rust Host 摘要保持 `1ed21d0c0f2cc18b89bdb824aeb98075da834c442dd5bbf3782e3ab83bd2def4`。

**Unchain 运行时配对 MATCH。** 实际 UI 由安装应用 ASAR 加载。四次 sidecar 的诊断都从实际处理请求的进程返回，三个关键 Unchain 模块来自该次 PyInstaller 解包路径。冻结 sidecar SHA-256 为 `6888c660236f3b104007514f0e47ab22b92d923c6994548edd08f4fd645224b8`。Sol 将归档中 379 个 Unchain 模块和同一 retained wheel 规范化编译比对，全部一致。Wheel SHA-256 为 `a1e2b056b6ad7c93f6767b0fe57c30ff4c8468ea8548dc635e0846805ae6ada6`，实际 manifest 为 `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。每个引擎的 journal 有 11 条事件，首轮 6 条的原文、顺序和摘要保持一致，第二轮使用新 attempt 和新审批标识。

安装版默认关闭离线入口，非法模型端口同样关闭。两次启动的 Host、历史和运行时来源 IPC 均拒绝，未启动 Rust Host。另取安装 ASAR 的准入模块实测未知清单版本、额外字段、缺清单、缺试件及错摘要。Electron 回归 84 个套件通过，1,405 项通过、5 项跳过。聊天定向测试 24 项通过，冻结侧车路由测试 4 项通过。

两套引擎各有 6 条成功的本机回环 fixture HTTP 请求。零账号登录、零真实模型请求。界面在冷启动仍显示设置引导，点击「Skip for now」后恢复原聊天。Codex 的合成模型也显示模型元数据回退提示。本次覆盖已结算回合后的冷恢复。跨退出保留待决审批、异常崩溃恢复、其他平台与正式发行继续按各自里程碑验收。

## 2026-11-29 同一 DMG 的干净 macOS 客体复测

**客体新装与离线文件配对已验证。客体运行验收 NOT_RUN。** 本次从 Apple 恢复镜像创建独立的 macOS 27.2.1 arm64 客体（26B131）。官方 IPSW 的实测 SHA-256 为 `233e85a09887579d47d0b195e7db72be7f204261059c6946f719acf6b300814f`，VZ 安装完成并实际进入首次配置后的桌面。测试客体无虚拟网卡，只挂任务专用输入和证据目录。前一条本机验收是在 macOS 27.2 更换 PuPu profile。

同一 PuPu QA DMG 的 SHA-256 为 `68fe279a170d43d8feae97b2fe58774e225ebfce208bf7a054a108d6572811f8`，Sol 独立复算原件与传输件。Terra 将只读挂载的 DMG 内容复制到已关机客体克隆的 `/Users/pupuqa/Applications/PuPu OpenBox Offline QA.app`。8,478 个条目的文件摘要、权限位和符号链接目标均一致。签名的顶层 strict 校验通过，deep strict 在 Electron Framework 报 `code has no resources but signature indicates they must be present`。这是宿主侧离线复制及签名检查。客体自己的安装流程、Gatekeeper、实时 sidecar 导入与正确加载的 manifest 均未运行验收。

Computer Use 能看到真实客体桌面与共享输入，坐标操作随后持续返回 `noWindowsAvailable`。切换控制台后仍无法向客体可靠发送点击或组合键。尝试通过克隆客体用户的临时测试启动代理执行原 DMG 验收。两次重启均未产生脚本入口日志、测试目录或应用启动证据，已移除该临时代理。未观察到 Codex 或 Claude 原生会话、工具、聊天内审批或冷恢复。零外部账号登录，零模型请求。

下一轮需要在可操作的干净目标系统中记录真实进程，验包内 Rust Host 的网络自检是否能在无 CLT 时启动，并实际运行 vfkit 的 Linux 来宾工具。包内 Host 硬编码 `/usr/bin/python3` 已通过源码和二进制复核。Apple 的 macOS 来宾配置未发现公开的嵌套虚拟化开关，这两个问题均尚无本客体的运行结果。

## 2026-11-29 CP2.5a 固定引擎包与普通聊天

本机 macOS arm64。Terra 实现，Sol 独立核验。PuPu 的本地验收应用从普通模型下拉选「Claude Code CLI」和「Codex」。包内提供 Rust Host、Node 和测试工具。首次发送会从固定的 npm/GitHub 地址获取适配器与 CLI，核对归档和文件摘要，再将验证过的版本发布到测试档案专用缓存。两套引擎分别保留可写状态。

| 验收项 | 本机实测 |
| --- | --- |
| 按需安装和终端隔离 | 新 PuPu 档案从两个引擎均未安装开始。实际子进程运行私有 Codex `0.172.0` 和 Claude Code `2.1.331`。终端二进制解析路径、SHA-256、版本 `0.157.0` 和 `2.1.311` 前后完全一致。终端配置路径的测试标记完整。 |
| 工具和聊天内审批 | 两套真实 ACP 都通过 PuPu 中的「允许一次」调用实际 SHA-256 工具。输入 `abc` 的结果为 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`，各有一条 Unchain 工具回执。 |
| 多聊天与缓存复用 | 同一个 Claude Host 先完成一个聊天，再以同一套已安装引擎处理另一聊天。两个聊天各有自己的原生会话，第二个聊天拒绝后无工具回执。修复后的测试版保留模型下拉供首次派发前切换。 |
| 冷启动与历史 | 完全退出后换新 Electron、Rust Host、CLI 和 Unchain 进程。两套引擎从原聊天继续，Host 和 CLI 记录的原生会话 ID 一致。两次拒绝均完成且无新增工具回执。最终 41 条 Unchain 记录保留了冷启动前的 31 条原始记录。四个缓存文件的 SHA-256 和修改时间保持一致。 |
| 实际运行来源 | 相同冻结 Unchain sidecar SHA-256 `6888c660236f3b104007514f0e47ab22b92d923c6994548edd08f4fd645224b8`。每次验收启动均从运行中的 sidecar 回读取包内导入来源和 retained wheel 对应 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。 |

所有模型交互通过各自的本机回环试件。验收未登录账号，未调用厂商模型服务。正式签名、公证、干净系统安装、独立账号资格、Settings、Stop 和 Question 仍保留原验收项。

早期一轮 Claude 等待审批超时，原操作留在 `Unknown`，没有重发，也没有审批决定或工具回执。另建的 Claude 验收聊天已完成「允许一次 → 完全退出 → 原生会话续聊 → 拒绝」，该结果与早期超时分别保留。

Sol 复测通过 Electron 86 套共 1,418 项，5 项跳过，前端 30 项通过。实测日志共 23 次回环模型试件调用。最终退出后 15 个观测进程全部结束。证据见 [包与工作区比对](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25a/evidence/sol-final-package.json)、[实际 Unchain 来源](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25a/evidence/sol-final-actual-runtime.json)、[SQLite、Host 与原生会话对照](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25a/evidence/sol-final-native-correlation.json) 和 [缓存与回环对照](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25a/evidence/round4-final-boundary.json)。

## 2026-11-29 CP2.5b 同一 QA DMG 的干净 macOS 复测

Terra 更新 Rust Host 和打包脚本。Sol 独立核对 DMG、实际消费者和客体证据。两次测试从已安装的 Apple 恢复镜像分别克隆空白 macOS 27.2.1 arm64（26B131）虚拟机。客体启动时核实没有 PuPu 安装、PuPu 测试档案、CLI 缓存、全局 Codex 或 Claude、原生账号目录、Xcode 或 Command Line Tools。客体内只读挂载 QA DMG、复制应用并卸载镜像，从安装后的应用启动。

- 两次都使用 SHA-256 为 `969e61132dbb6051914e29f5cdd2bfc6fac046e60cc34372fa7323948dc56b04` 的同一个 DMG。镜像和实际安装应用的摘要匹配。安装后 `codesign --verify --deep --strict` 通过。签名为 ad hoc，Gatekeeper 正式分发评估未通过，`AC-041` 的正式签名及公证验收仍待完成。
- 镜像未包含两套 CLI 或适配器资产。干净缓存从固定公开来源下载并验证 Codex ACP `2.12.1` 与 Codex `0.172.0`、Claude ACP `0.113.0` 与 Claude Code `2.1.331`。实际进程使用 PuPu 专用版本目录。Rust Host 自校验回环网络可用并确认外部 socket 被拒绝，启动不依赖宿主 `/usr/bin/python3`。
- 实际 PuPu 渲染器读取到冻结 Unchain 的模块来源和期望 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。已安装 sidecar 摘要为 `6888c660236f3b104007514f0e47ab22b92d923c6994548edd08f4fd645224b8`，Rust Host 摘要为 `53f9cfcf877620480c1cc34a721e18940b101fcded5bb12f8a6024ea25e3637b`。
- 两套真实 CLI 的首轮从普通聊天的模型下拉发起，点击「允许一次」后均得到工具对 `abc` 实际计算的 SHA-256 回执 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`。客体 `kern.hv_support=0`，因此打包时显式选择 `qa_host_in_memory` MCP 执行路径。依赖 vfkit 的包内 C3 执行仍需在支持虚拟化的目标上另验。
- 首个客体在审批等待期间控制台丢失鼠标操作，Codex 原操作超时后记为 `Unknown`，无审批决定、无工具回执、无重放。第二个客体的独立聊天完成首轮；冷启动前 30 个观测进程全部退出。模型交互只访问客体回环测试服务，全程零账号登录、零真实模型请求。

实际冷启动与第一次聊天使用相同已安装应用和资料目录。Codex 原聊天在客体 OS 重启后通过界面恢复首轮工具回执，发出下一条消息，复用原生 thread `01a228f6-6e47-7941-a123-56aa7fb8d74b` 并生成新审批。控制台再次失去鼠标，新审批超时成为 `Unknown`。Unchain 保留首轮全部 12 条记录，新 Codex attempt 增加用户消息、Host 启动和审批事件，共 3 条。原操作未重放。

再次冷启客体后，通过实际安装版渲染器的 preload IPC 验证 Claude Code CLI。原 PuPu 聊天绑定的原生会话 `67ea6139-ca26-417e-8910-862dbce68d11` 保持一致。首轮六条 Unchain 记录和原回执保持原样，第二轮使用新 attempt 和新审批，拒绝后完成且无新回执。该轮通过接口验证，未通过界面点击拒绝。四个引擎缓存文件的内容摘要和修改时间均一致。该轮退出后 26 个观测进程全部结束。

Codex 另用一段独立测试聊天补验冷启动后的完整结算。安装版 preload IPC 首轮允许一次并收到 SHA-256 回执。完整退出 13 个进程后重新启动，sidecar PID 从 `733` 换为 `1055`，两轮均使用原生 thread `01a22906-f246-73e0-97ed-db0a1462690e`。重开后产生新审批，拒绝后完成且无新回执。首轮六条 Unchain 记录完整保留，最终十一条。该轮也是接口验证。退出后另有 13 个观测进程全部结束。

Sol 独立核对最终 31 条 Unchain 记录，各阶段已提交事件的内容和摘要保持一致。成功复测客体共记录 16 次回环试件请求，Codex 10 次、Claude 6 次。签名、包摘要、实际来源、缓存、回环请求、Unchain 记录及只读提取的原生会话索引见[本地验收证据](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/evidence)。两套 CLI 的聊天内「允许一次」均由实际界面验证。两套 CLI 的冷续聊和拒绝结算由安装版接口完成验证。控制台输入不稳定，重启后的「拒绝」按钮仍需界面复测。

### Models 页直接下载复测

`BC-024 / SEQ-020 / AC-040` 的下载入口使用本机签名 QA 应用验证。Terra 实现，Sol 独立复核。新建空缓存测试档案，在实际 Models 界面分别点 Codex 和 Claude Code CLI 的下载按钮。两项各自显示安装中并禁用重复点击，完成后显示已安装。全进程退出并重启，实际安装版 IPC 重新校验两个缓存均为已安装。

四个 CLI 和 ACP 文件位于该档案的 `profile/openbox-managed`，摘要与固定清单匹配。终端 CLI 的解析路径、二进制摘要和配置文件元数据前后一致。安装流程未产生原生会话、Unchain 离线聊天记录或回环模型请求。失败重试、重开竞争和过期状态恢复由单元测试覆盖。该次实测使用本机 QA 打包应用，证据见[安装记录和实际来源](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/models-download-cta)。

### 官方 CLI 本地预览与卸载

`BC-025 / SEQ-021 / AC-045` 的本机预览使用独立的 `official-profile`，保留先前离线资料和用户会话。两个真实 CLI 均从 Models 安装。在实际 Models 中卸载 Claude Code CLI，该行回到未安装且 Codex 仍显示已安装。重装后两项都已安装，并实际显示 Sign in、Open CLI、Refresh models 和 Uninstall。

实际新包的冻结 Unchain 来源匹配原 retained wheel。对同一签名包的固定安装文件执行 `--official-acp`，两套实际适配器均返回 `unauthenticated` 与空模型列表。启动脚本、模型 ID 准入和缓存租约用本机命令生成测试验证。未执行账号登录、`session/prompt` 或真实模型请求。用户登录后模型选项读回和官方服务首轮待实测。当前正式服务交给原生终端。PuPu 聊天内正式模型派发未接通。见[本次证据](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/official-preview)。

### 官方 Codex 与 Claude Code CLI 普通聊天

`BC-026 / SEQ-022 / AC-046` 在 macOS arm64 的本机 ad hoc 签名测试包中验证到登录前。Terra 实现 Rust Host 和聊天界面，Sol 独立核验协议、桥接和运行门禁。包内 ASAR 摘要为 `0714375128b04ecb51b60cedf1197cbdb7493f40c115a62998305bf4aa708b42`，Rust Host 为 `703303293c3649424f07b67478e75394b109709188166de176f4a5537bc4355d`。实际测试渲染器经 IPC 回读了期望的 Unchain manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`，三个模块来自同一已打包 sidecar 解包目录。

- Computer Use 在独立无账号资料目录的普通聊天中分别选中 Codex 和 Claude Code CLI。聊天输入框上方显示 Sign in 和 Refresh，未登录时发送禁用。真实模型选项来自官方适配器的认证后元数据。自动化检查显式模型 ID 的派发、响应回读、旧认证检查隔离以及同一操作键的意图核对。
- Sol 使用同一摘要的 Host、实际固定适配器、真实 CLI 和全新私有状态目录，分别得到 `unauthenticated`、空模型目录和聊天派发前的 `OPENBOX_AUTH_REQUIRED`。后续查询返回未知运行，两个 Host 无持久会话或运行并正常退出。全程零账号登录、零真实模型请求。
- Electron 4 套 56 项、最终定向前端 3 套 47 项通过。Rust Host 测试和 `cargo check --locked -p openbox-host` 通过。此本机切片只提供文本聊天。用户账号登录后的官方模型列表、服务首轮往返及正式冷恢复仍待实际验收。

来源见[包摘要和实际 Unchain 消费者](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/official-chat)。

用户自行完成 Codex 登录后，原先的模型控件只观测到会话当前模型。Host 改为使用固定 Codex adapter 的目录请求，延长元数据读取期限，并允许有效目录缺少当前值。更新后的实际签名包保留同一 ASAR 和 Unchain，Host 摘要为 `4e50cd7164a0e35535e2bea6f9841fda174048a2dbceafb9eff3bc45aca58b20`。在保留的独立资料目录中，经签名包的元数据入口回读到已认证和 10 个官方 Codex 模型。此调用仅查询模型目录。Claude 已验证登录入口和未登录门禁，登录后的目录、两套模型真实首轮和正式冷恢复待用户测试。

用户在 PuPu 发送的第一条 Codex 测试消息在派发前返回 `OPENBOX_AUTH_STATUS_UNAVAILABLE`，当时模型目录已可读取。原运行没有 Host 会话绑定或运行记录。通过同一账户对照实际固定 adapter，带原有执行限制和单独读目录的路径都先返回 `unknown`，随后返回 `authenticated`。聊天 Host 改为对当前 ACP 进程串行地检查认证，总等待上限为 15 秒，明确未登录和一直未确认都在模型派发前结束。

修复后的实际安装包 Host 摘要为 `4ae812b6e6332aba6995fd5c27035bb0fc2e9b877983db20a4da16587801bf55`。独立干净资料目录回读包内 Unchain 的预期 manifest；实际受限 Host 只读认证入口对 Codex、Claude 均在干净私有状态返回 `OPENBOX_AUTH_REQUIRED`。用用户已登录的同一 PuPu 配置、同一打包 Host 和同一预派发认证函数冷启检查，Codex 约 2.16 秒内返回 `authenticated`，会话绑定和运行记录未改变。Sol 独立通过 Host 的 38 项测试。保留原聊天和账号，未替用户重发；实际模型回复仍由用户验证。

证据见[认证检查和包内来源](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/official-chat/auth-recheck)。

用户在普通 PuPu 聊天中选择 Codex 的 6 Sol（请求模型 ID `gpt-6-sol`），亲自发送短文本并收到真实非空回复。实际 Rust 运行记录为 `completed`。同一条已提交的回复还混入原生 Code Mode helper 缺失警告及本机路径。固定 Codex ACP v2.12.1 在未协商 `session.notices` 时把原生警告包装为 `agent_message_chunk`。已按固定版协商结构化通知，仅官方 Codex 文本投影要求原生消息 ID。结构化通知和无 ID 的诊断不进入回复；关联原生消息的文本原样保留，空回复不记为成功。旧聊天和运行记录原样保留。

Sol 用实际发行的 ACP 代码离线对照协商前后警告形状，并验证以 `Warning:` 开头的正常文本仍保留。独立 OpenBox Host 测试 39 项通过。新安装包 Host SHA-256 为 `a99e32bbe30decefefff080022d598e409052c1bbd28ad744780f4016782a54d`。包内 Unchain 消费者来源和 manifest 匹配。未登录的 Codex 和 Claude 继续在预派发门禁拒绝。本次修复未代用户发送模型请求，更新后官方回复实测待用户下条消息。

用户随后确认 Codex 文本往返通过，又在独立 PuPu 普通聊天中亲自登录 Claude Code CLI、选择界面显示的 Opus 5.5 并收到真实回复。现有 QA 包的 Claude Host 记录使用请求模型选项 `opus`、终态 `completed`、非空正文和零工具批准。Codex Host 记录另有一次使用 `gpt-6.1-terra` 正常完成的真实文本往返。此次通过范围是普通文本、账号和选型；待续的正式工具与 Skill 由 AC-047、AC-048 记录。

### 工具执行端和 Skill 准备的开发验收

AC-047 的开发 Host release SHA-256 为 `27b6e90ae278877670bb9ed2a4939f9a5c82543752354bb7a843f340edde52bb`。直接回环 HTTP 验证了控制及 MCP 凭据不能互用、浏览器 Origin 拒绝、运行及批准身份、输入封闭、重复调用、允许、拒绝、取消和回执对应。独立 TCP 断开检查进入 `unknown`，迟到的允许返回 HTTP 409 且没有回执。Host 自动化通过 40 项。

固定的 Codex ACP 2.12.1 和 Claude ACP 0.113.0 实际建立原生会话，经各自 CLI 的 HTTP 客户端协商 MCP 2025-03-26，使用独立凭据各发现一个参数封闭的 `sha256_bytes`。随后使用回环模型试件实际触发工具调用。两套引擎均各自通过一次允许、一次拒绝。Codex 回读 read-only mode，测试端按 toolCallId 核对原生请求前的工具参数。Claude 保持默认原生 mode 并清空原生内建工具。两套调用都等待 Host 自己的批准。允许后得到 `abc` 的正确 SHA-256 和一条审批关联回执，拒绝后无回执。这些检查使用独立临时目录，模型与 MCP 流量只到回环地址。生产 Code Mode、PuPu 聊天的正式回执投影及耐久恢复仍待验证。见[可执行入口与复测命令](offline-pupu-tool-lab.md)。

AC-048 的准备接口已在 PuPu sidecar 开发入口验证。用实际匹配的保留 wheel 测了安装 Skill Pack 的确切身份、授权、版本、正文摘要和单次读取。必须存在有效 sidecar 请求头令牌，默认关闭。最终 28 项定向测试通过，包含既有 inventory 和预览回归。实际 Flask 消费者的 Unchain、运行协议和 Skill reader 均从 SHA-256 为 `a1e2b056b6ad7c93f6767b0fe57c30ff4c8468ea8548dc635e0846805ae6ada6` 的 retained wheel 展开根加载，manifest 为 `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。尚未由打包 PuPu 发送 Skill 上下文。见[Skill 准备合同](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/docs/implementation/openbox-skill-preparation-plan.md)。

### 2026-11-30 PuPu 普通聊天的工具选择、批准与结果

`BC-029 / SEQ-025 / AC-049` 使用本机签名 QA 包。Terra 实现，Sol 独立核对 Rust Host、冻结 Unchain 消费者与事件摘要。实际 ASAR 为 `5662fb68e6d0f29db8bb314fb57f508c5eabb2bc7da54b585b76c2803228cde1`，Host 为 `68f58e8416bdbe932738906725b3627789ea41418c690599319147c835ad0a36`。实际冻结 sidecar 与保留 wheel 的来源匹配，manifest 为 `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。

| 引擎 | 聊天内允许一次 | 聊天内拒绝 |
| --- | --- | --- |
| Codex CLI 0.172.0 / ACP 2.12.1 | `782e8ec0`，一条关联结果回执 | `70bdb981`，显示 Denied by user，无回执 |
| Claude Code CLI 2.1.331 / ACP 0.113.0 | `11e55513`，一条关联结果回执 | `beb80ca8`，同一聊天继续，显示 Denied by user，无回执 |

两套引擎都在 PuPu 的工具选择器中选用 SHA-256。允许后结果卡显示 `abc` 的摘要 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`。较早一次 Codex 审批等待过期，原运行 `a6a7fdda` 保持 `Unknown`，无决定或回执，未自动重发。同一原生会话中的连续批准与拒绝、未选工具、改选门禁、冷启动回执和过期批准另由包内 Host 直接复验。Sol 逐条核对上述 25 条 Unchain 事件及 14 次回环模型试件请求。见[打包来源和验收记录](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/chat-capabilities)。

### 2026-11-30 PuPu 普通聊天的只读 Skill

`BC-030 / SEQ-026 / AC-050` 复用同一独立资料目录和冻结 sidecar。在普通聊天通过 PuPu 自有选择器选用已安装的 `skillpack.pupu-readonly-qa / readonly-qa`。最终签名包的 ASAR SHA-256 为 `c2e1ed4687d1d0c3ba2f6a4dc3dee409c0d20bae1f4f26a5e2b35fc8f9c31410`，Rust Host 为 `03778647d0af8bd390c26338190b16d020bc923b1e3dfd3833411246dc75e934`。实际 sidecar PID 为 `54738`，manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。

- Codex 在同一原生会话先跑无 Skill 对照 `83d58d2a`，然后在最终包选中 Skill，`c41022bb` 收到 `Read-only skill received`。选择 `None` 后的新运行 `28457c3f` 没有挂载新 Skill，回环模型仍可收到此前轮次里的历史上下文。
- Claude 在 `089b6cc4` 后退出另启所有 QA 进程，重新选择 Skill，继续原生会话的 `f7c75ec3` 收到确认。最终包的独立新会话 `39e12926` 在原生记录和回环请求内均带 Skill 文本，试件首轮仍返回默认文本，后续同会话的 `211913d3` 收到确认。脱敏请求形状记录了 SDK 初轮另发合并请求，以及后续请求里 Skill 出现在历史与当前文本的不同位置。结论限于离线投递与聊天续接。
- Unchain 保留原始用户消息和 Skill 身份及版本。上述测试的 Host 与 Unchain 记录不含 Skill 正文，也没有批准或工具回执，回环请求没有公布 SHA-256 工具。Host 实测接受 65,536 字节正文，拒绝错误摘要和超限输入；主进程测试覆盖陈旧版本、不可用来源和渲染端自带正文。只读 Skill 不扩大工作区或工具权限。

本轮工具和 Skill 验收共记录 27 次模型试件请求，全部为 `127.0.0.1` 的预期端点。使用实际固定 CLI。独立离线资料目录中启用工具与 Skill，官方服务只保留已验文本入口。见[包摘要、实际来源和验证记录](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/chat-capabilities)。

### 2026-11-30 官方普通聊天的工具与只读 Skill 预览

`BC-031 / SEQ-027 / AC-051` 在新的独立 `official-profile` 启动。未复制旧档案账号或聊天。Electron PID 为 `22355`，实际冻结 sidecar PID 为 `22670`。通过打包渲染器的私有继承管道验证实际加载的模块根与 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`，并通过真实 sidecar 取得预置 `cli-skill-check` 的身份和版本。ASAR 为 `76974c78c669ae19ff1b7a8fa83c09a153911de6b359d3f08465b1e878f686e7`，Host 为 `d095808edb9ed7f079efca97160be4755b4635255670e51b120207c6f2ebe523`。两套引擎缓存均通过固定摘要校验。实机打开普通聊天，确认两套 CLI 均可选、SHA-256 可从工具选单选择、只读 Skill 能显示。留在 Codex 登录入口，无在途运行。

Terra 的 Host 测试通过官方能力准入、重复运行键、旧线程工具默认、工具聊天第二轮拒绝、已知工具事件相关性、过期批准与回执。相同 Host 二进制的两套固定真实 CLI 回环试件通过工具允许、拒绝、回执和 Skill；该套试件使用离线分支。PuPu 定向前端 33 项和 Electron 64 项通过。Sol 以同一包内 Host 独立验证实际 Claude 未登录时在创建运行前拒绝普通和选了工具的请求，坏工具与未鉴权控制请求也被拒绝。Codex 的等价回环隔离探针在 macOS 上因不能嵌套 Seatbelt 而未达认证，实际应用的 Codex 登录入口已验证。

用户亲自进行官方登录和真实消息发送。官方模型发起工具、允许/拒绝和结果、只读 Skill 完整投递均待此次用户验收。当前官方预览每个工具聊天只接受一轮，另一次工具测试使用新聊天。证据见[包摘要及实际消费者](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/official-capabilities)。

### 2026-11-30 统一模型与工具选择界面

`BC-032 / SEQ-028 / AC-052` 沿用同一测试档案更新应用。Codex 和 Claude Code CLI 各自作为现有模型菜单左栏入口，右栏取各自原生模型目录。登录、账号与刷新放在 Models 的 Provider 面板。输入框上方的 CLI 按钮、模型和 Skill 选择器已移除。只读 Skill 在既有工具多选列表内显示名称，点击选择或清除均不选择 SHA-256。没有额外 Skill 控件区域。

Terra 实现，Sol 复核。前端六套针对性测试通过，覆盖按引擎显示模型、原生模型选择跨引擎切换、Provider 刷新和卸载竞态、工具与 Skill 选择独立、历史与草稿隔离。Sol 另验 sidecar 尚未就绪时不读 Skill，服务就绪后同一聊天自动加载。实机通过 Computer Use 确认简洁输入区、模型左右分栏、工具面板中 SHA-256 和 `cli-skill-check` 的普通选项行，并实际选中与清除 Skill。两套 Provider 的登录和刷新入口均在实际应用中检查。此档案仍未登录，官方模型列表和消息继续由用户验证。

最终 ASAR SHA-256 为 `c6c19441d34676229620c85e5226dc1769c823a7e4eb7e96e4fbbc712a7c5a6e`。保留同一 Host `d095808edb9ed7f079efca97160be4755b4635255670e51b120207c6f2ebe523` 与 frozen sidecar `0e5b2c3487f56acaa88b145ebc3eb870166cf92ff79cb717f764cf30c40dda20`。实际 Electron PID `80879`，sidecar PID `80887`，同进程模块来源与 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b` 匹配。用户资料保留在原档案，官方运行数保持为零。本轮没有登录或模型消息发送。实例停留在 Codex 的 Provider 登录面板供用户测试。见[最终包和实际运行记录](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/composer-cleanup)。

### 2026-11-30 恢复已登录档案的实际模型目录

前次使用的新档案没有登录，界面仍提供 `Current session model` 占位选项，造成实际模型列表缺失的体验。已删除该虚构选项，更新到用户原来完成两套登录和文本测试的 `PuPu Chat Acceptance.QaNi2BNn/official-profile`，并关闭后建的干净档案实例。没有复制账号文件或聊天。目录检查另发现 Codex 冷启认证状态可能在原先两次检查后仍为 unknown，现与聊天入口复用同一 ACP 进程上最多 15 秒的认证等待，明确未登录时立即返回。Electron 元数据进程上限调为 75 秒以容纳初始化、目录检查及子进程清理。未发送模型 prompt。

同一原生账号与新 Host 实际返回 Codex 10 个、Claude Code CLI 14 个可选模型。Computer Use 在实际安装版模型菜单中观察 Codex 全部 10 个名称，并实际选择 `6.1 Terra`，输入内显示 `Codex · 6.1 Terra`。同一菜单搜索 `Opus` 观察到 Claude 的 Opus 5.5、Opus 5、Opus 4.8、Opus 4.7、Opus 4.6 等实际目录项。原档案聊天 ID、三个已完成运行与原生线程绑定均保留。没有登录或发送新的聊天消息。

Terra 修改、Sol 独立复核。前端相关四套 80 项、Host 45 项测试与 Host Clippy 通过。最终 ASAR 为 `33b54eedc03101965604d688e9b3295111cea2bbdcb0da66b325e75d3f778b8d`，Host 为 `83e2ccba4ee36a5ec21b523bfba10d4514e0dc56d011f44d19505b4c5d175606`，继续复用冻结 sidecar `0e5b2c3487f56acaa88b145ebc3eb870166cf92ff79cb717f764cf30c40dda20`。实际 Electron PID `11161`、sidecar PID `11170`，进程模块根及 manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b` 匹配。见[目录、原生会话与包证据](/Users/red/Desktop/GITRepo/PuPu-openbox-offline/.local/openbox-cp25b/model-list-restore)。


### PuPu actual Core tool bridge — 2026-11-30


AC-002 packaged pair: MATCH. The same retained wheel/frozen sidecar/Host used above were installed into the original authenticated QA app, preserving the profile. ASAR `b6bf5c10905e585fa80f8277732057af3abbbde763615f79f74936cca5992ecd`; Host `deb718a46cf10d28a275170daab293286c6a99b5427c2c098433c4d995cd8bb8`; sidecar `eadddc837b8055705599a53d074ce7b838ec10dfcdefe4089ae08017c524d2ac`; QA manifest `11a76494cbcb01e84aa4554563c3fdd6fd1243860b45d849a3744de8413394be`. Deep/strict local signature passed, and extracted ASAR Main/preload modules equal the tested sources.

Observed Electron PID 15390, actual frozen sidecar PID 15415. The live consumer reported `pupu_tools:true` and actual Unchain/runtime-protocol/ToolExecutionHarness module paths from the same fresh package extraction, manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`. CUA verified actual Codex model choices, Core-only existing picker with supported-scope description, and existing workspace picker. A new empty chat has Codex 6.1 Terra, Core and the isolated CLI Tool Acceptance folder selected. No extra composer controls were added. Original two chats and all native run/thread identities remain unchanged; no in-flight task and no vendor model prompt was sent. App remains running for the user's expressly requested manual test.

Evidence: `.local/openbox-cp25b/pupu-tools/installed-acceptance.json`, `runtime.json` and `tools-combined-e2e/result.jsonl`. These installed UI checks prepare the user's test; live service tool proposals/approvals/result cards remain user-run, and same-chat subsequent tool operation is still unavailable in this QA preview. General release rollout and unverified capabilities remain INCOMPLETE/off.

Independent Sol combined offline acceptance: both engines read→write allow/deny, 4/4 PASS through actual Main, Host, frozen ToolExecutionHarness and pinned real CLI/ACP against local model fixture. Tool receipts and filesystem effects checked; never substituted a tool executor stub for this combined result.


## Final combined checkpoint — 2026-11-30

This supersedes the earlier eadddc/b6bf tool-only handoff. Final installed ASAR `0c0c559c4aef1e401ea1a63ed70d3c74f9dc03fad364a7d3d9b2fc1c124e7d7c`, Host `b1ba7c1894bce26f75d038752021b62b790eb810a1f3af0ed346251101fa02eb`, frozen sidecar `9345a574d46109c2cda074136a50a14235df80fe353360d55e57eb686bbc785c`, QA manifest `e8aeb39f4a381a408b62d1bfab5936e260fbbb4b592f199648d23afdfe831477`. Codex ACP 2.12.1 and CLI 0.172.0 remain fixed; the official same-version helper is now complete in the private managed closure, raw SHA `0694f0e5c606a0015786cb94fb527b9526b4d892574cf5ba0e6bc7618cbc0d9d`. No flag-based substitute was shipped. Retained wheel `a1e2b056b6ad7c93f6767b0fe57c30ff4c8468ea8548dc635e0846805ae6ada6` and actual manifest `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b` unchanged. Deep/strict local code signature and tested Main/preload ASAR source comparisons passed.

Sol independent exact-pair offline validation: Codex actual gpt-6.2-sol through native Code Mode and Claude native sonnet each passed high effort + read→write allow/deny (4/4), including invalid effort followed by corrected attempt on the same chat. Two independent invalid-effort attempts generated zero local model HTTP requests. User-turn wire contained the requested high value. Deferred discovery exposed all five rooted Core descriptors, each invocation had its own real sidecar receipt and code_diff approval; deny produced no file. Native unknown namespaces/tools failed without added permission or MCP calls; no blanket code-mode approval was introduced. Monitored Host/adapter/CLI/helper processes from the sampled test exited across all observed process groups. This proves the specific cleanup, not general OS file/network isolation. Evidence: `.local/openbox-cp25b/tools-combined-e2e/effort-code-mode-codex-{allow,deny}.jsonl`, `effort-helper-pair-claude.jsonl`, `effort-helper-pair-invalid.jsonl`, `effort-helper-process-cleanup.jsonl`.

Electron: 89 suites / 1,442 PASS / 5 skipped. Host: 52 tests and clippy PASS. Core sidecar retained-wheel: 12 PASS. Frontend targeted hook/AttachPanel: 49 + 92 PASS before final independent review. Official managed installer completed fixed archive download, unpack/hash admission and version-scoped uninstall in a separate profile; complete Codex closure also installed through that installer into the original user-requested private profile. Global terminal versions and account directories were not substituted or copied.

Installed consumer MATCH: Electron PID52599 / actual frozen sidecar PID52615, with Unchain/runtime protocol/ToolExecutionHarness paths in the same fresh `_MEI` extraction. CUA in the original authenticated app selected Codex6.2 Sol, moved the existing effort slider Low→Medium→High, selected ClaudeOpus5.5 and moved Default→Low→Medium→High, then switched back and confirmed CodexHigh was restored. No controls were added above the input. Core and CLI Tool Acceptance workspace remained selected. Original chats/native run/thread identities were preserved. A new empty chat is focused, no message sent; the instance is deliberately running for the user's manual test. Evidence `.local/openbox-cp25b/pupu-tools/installed-effort-acceptance.json` and `runtime.json`.

Qualification remains narrow: Core read/write/edit/glob/grep only; shell/LSP/web-fetch/MCP/Vault/typed questions unavailable, five-tool descriptors enforce that scope. One tool-bearing operation per fresh official chat; sequential calls within that operation are covered. UI choices and offline wire proof do not substitute for user-run vendor calls. General release rollout, broad OS isolation and untested providers/platforms remain INCOMPLETE/off.
