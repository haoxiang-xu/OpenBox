# 代码、证据与当前状态

本页为 2026-12-01 的只读交接快照。具体源码、工作区未提交内容和精确制品证据共同决定
可接手范围。所有时间均按 America/Vancouver 解释。

## 代码归属

| 代码线 | 本机目录 / 分支 | 基线与状态 |
| --- | --- | --- |
| 原生 Rust 迁移 | `/Users/red/Desktop/GITRepo/OpenBox-native-cp41` / `codex/openbox-native-cp41` | HEAD `a1b5c7d`。M1–M3 与独立验收修复已本地提交 |
| 平台 Host / 外部引擎 | `/Users/red/Desktop/GITRepo/OpenBox-c1` / `codex/openbox-c1-host` | HEAD `00f605f64c32c94596d59e1d156e92333aa1850d`，实际实现仍有工作区改动 |
| PuPu 当前集成 | `/Users/red/Desktop/GITRepo/PuPu-openbox-tags` / `codex/openbox-cli-model-tags` | HEAD `176d77d9a5b3cf55b580ca423ec9d4ed8f38946f`，实现仍有工作区改动 |
| 原架构树 | `/Users/red/Desktop/GITRepo/OpenBox` / `codex/architecture-shared-execution-core` | HEAD `00f605f`，部分后续平台设计另有未提交改动 |
| Python 行为参考 | `/Users/red/Desktop/GITRepo/unchain` | M1/M3 固定 `9af29599b4e93f36eb2b93fefd1abb51907dfff9`，本机工作区有其他改动 |
| 共享知识 | `/Users/red/Desktop/GITRepo/central-workspace` | 研究路径见 knowledge-index；仓库有无关在途工作，仅取本项目资料 |

OpenBox 远端为 `https://github.com/haoxiang-xu/OpenBox.git`。本次只读查询看到架构分支
远端仍为 `00f605f`，未发现远端同名原生分支。因此仅 clone GitHub 不能取得 M1–M3。
便携包保留原生 Git bundle，或在本机直接使用原生工作树。

旧 `PuPu-openbox-offline` 路径已不存在。PuPu 当前 clone 曾从安装 ASAR sourcemap
恢复 frontend/Electron 基线，因此其内容与 Git HEAD 有额外差异。阅读其
`docs/implementation/openbox-cli-model-tags.md` 后再决定接收范围。

## 原生实际交付

| 阶段 | 已验内容 | 后续范围 |
| --- | --- | --- |
| M0 | 架构、盘点、复用研究和旧 Ratatui 实验台 | 旧 lab 是 scripted 证据 |
| M1 | 内存 Execution、Callable/Observer、受控 Tool、审批/撤销、去重、取消、回执归属、固定 Python 对照 | 完整 Run/phase/delta、慢 I/O、持久回执与执行监督 |
| M2 | genai 0.7.6、两次模型请求/一次 SHA-256 工具、headless 和 OpenTUI/Rust 真实配对 | 单 run/单工具范围。第二种模型协议、流式、多工具、通用 Host 接入待验 |
| M3 | 预算、费用估算、合法后缀、Trim、内存原文回查/分页、Python 对照、性能 | 尚未安装进模型主链；模型读取 Tool、持久归档、CAS、Summary 和重启恢复待验 |
| M4–M7 | 目标合同、盘点与阶段定义 | 按任务清单实施与逐项验收 |

原生提交顺序为 `698bf0a → f83c589 → a0122cf → 0c36450 → 027b2ff → a1b5c7d`。
最后一次独立验收修复了长审批滚动、超限模型输出、同消息重复工具 ID、重复结果
脱离原调用、浮点解析/规范表示五类问题。记录为 36 项 Rust 测试、六条离线 PTY 路径、
一次终端 Qwen3 任务和 10,049 个额外数值样例。原文见
[验收记录](../evidence/m1-m3-acceptance.md)。

H17（2026-12-02，AC-103，离线验证）把 M3 预算/Trim 接入原生模型请求链：run 可接续 canonical 转写，
放不下时在发送或审批前失败；Host 启动时核对 Ollama Modelfile 的 `num_ctx`。Host 仍为单次运行。
响应首字节后 10 s 无数据即断开（H02 补充）。

HTTP 读取峰值内存缺口已由 H02 关闭（2026-12-02，AC-102，离线验证）：每次模型交换经私有回环中继，
响应超过 272 KiB 线上字节时立即断开。慢速滴流仍只受 90 s 整体超时约束。原生借用快照保证视图存活期间原文不可修改，
当前还没有跨进程重启的 durable archive。

## 平台与 PuPu 的现场

- C1 G1 在平台树记录为 VERIFIED，覆盖真实 Rust HTTP/SSE、OpenTUI/PTY、allow/deny、
  Stop、查询、重复/冲突、detach、过载和终端恢复，模型请求为零。
- 固定的 Codex ACP 2.12.1 / CLI 0.172.0，与 Claude ACP 0.113.0 / CLI 2.1.331
  已验证多轮普通聊天和真实 Core 工具的允许/拒绝。模型端使用 localhost fixture。
- Codex 同进程 `session/load` 曾返回成功却继续使用旧 MCP endpoint/token。
  已验方案为每工具轮新建 owned adapter/CLI 进程，load 原 SID，重设模型，使用新的
  broker endpoint/token，完成 fence 与清理后再进入下一轮。
- PuPu item 3 v7 已有实际安装 GUI、typed questions、附件、Skill 资源与受限脚本验收，
  记录中已激活到任务实例。
- item 2 覆盖 Shell、已选 MCP、合成 Vault 授权和权限。接手快照时正做最后包/GUI验收，
  plan 尚无最终 PASS。候选包存在只表示已打包。
- 工具聊天完整 Host 冷重启后，当前仍要求新建聊天。历史可读，未决效果为 Unknown。
  item 4 承接冷工具会话续做与跨引擎上下文交接。
- C3 有 vfkit/Alpine VM、只读块、SHA-256 Callable、rmcp stdio、双 VM、停止与配额实验。
  最终 Box 定义、完整通用保证、干净目标系统与交付矩阵仍需验收。

精确来源优先读 PuPu 当前工作树的
`docs/implementation/openbox-cli-multiturn-plan.md`、
`openbox-cli-item3-plan.md`、`openbox-cli-item2-plan.md`。
平台 `docs/validation.md` 的最后 combined checkpoint 停在 11 月 30 日，
后续进度由上述 plan 和各自 exact-pair 记录补充。

| 已核对制品 | ASAR | Rust Host | sidecar |
| --- | --- | --- | --- |
| item 3 v7 已验 | `fe5375a9043556f36723fa968d17a2baa39b3015d6c8b08133ea5df9adcea914` | `fbd462ac630d4daa9c8cdd51ddf3cdec54046b7a2757e6267a0703d2559ff751` | `01ca0fd20aee6685f1aa3df643ae5c87b1454db699e16ee589244432607b1d1c` |
| item 2 候选待完验 | `b1d40ba493b8dc7558e4b80817dd1cd439c2e354315e2bd464597d99f49b8887` | `cb7592edcfde742643a915f0f601c28b0a7ef5821876d5c7fc2806c312186845` | `3acfe2f02abc32c656c273552f0aac24376c8b2a31c71ee3de5fd5062ae2b68e` |

两者近期记录沿用 wheel
`de5e53ed041c093b13952441a8e9f4962b9eea923d9ca86e63fac30e96fdcabb`。
实际核心 manifest 为
`sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。
旧测试的 wheel `a1e2b056…` 属另一固定制品，不能替换为“同版本”新 wheel 后继承 PASS。

## 接收与合并

共同修改的文件有 Cargo.toml、Cargo.lock、README，以及 docs 下的 contracts、
engineering-milestones、reuse、tui-integration。合并 workspace 成员时保留平台
`openbox-host/openbox-engine-probe` 与原生 `openbox-native-host/openbox-context/
openbox-execution/openbox-native` 的各自已验入口。

当前两套 TUI 为 `apps/openbox-tui` 和 `apps/openbox-native-tui`，生命周期也不同。
前者通用 Host 支持 detach/查询，后者由 UI 拥有单次 Host。先建立能力映射再合并入口。

**AC-053 重号（H01 已处理，2026-12-02）。** 原生的预算/Trim 对照改为 `AC-101`，平台 PuPu Core
工具桥保留 `AC-053`。原生线以后新增的 AC 从 101 起编号，规则写在 contracts.md 开头。
插件工单编号继续带 `#426/` 或 `#429/` 前缀。

未提交源码按文件清单、base SHA、哈希和 before/after 比较接收。PuPu 树含数千个未跟踪
环境文件，OpenBox Box 探针目录含 VM 资产。接手包只取源代码与文档，实际运行资产
另按来源与摘要安装。前锋在途工作需等到固定边界再冻结，覆盖工作区会丢掉新改动。
