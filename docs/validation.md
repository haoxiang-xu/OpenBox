# 本轮验证：M0 实验台与设计基线

观测日期：2026-10-24 UTC；本地 macOS arm64、Rust stable 1.99.1。

| 项目 | 结果 |
| --- | --- |
| Python 基线 | dev@d2aa98f54a9daa4862ba4cf529fe12406e380e34，独立只读克隆；原始工作目录未修改 |
| 源码盘点 | 340 个 Python 文件，151,223 行，按 20 个职责单元整理；顶层定义与位置存入机器清单 |
| 图探索 | 新索引绑定该固定 commit；概念 query + Agent/KernelLoop context，再对照源码。flow discovery capped，不以未命中证明不存在 |
| TDD RED | 先写 4 个行为测试，未实现 App/Mode/Status/draw 时编译失败；后实现 |
| Cargo tests | 4 个行为测试通过；包含两种入口、等待/允许/拒绝、提前/迟到响应、终态、reset 与按键后渲染 |
| Formatting / Clippy | fmt check 通过；clippy 全 targets 且 warnings-as-errors 通过 |
| Headless | SDK 允许路径完成；主动事件拒绝路径模拟写为零 |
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
Rust 二进制入口图结果为 UNKNOWN；Cargo target 和源码调用已确认，并通过编译、按键测试和 PTY 验证。
