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
