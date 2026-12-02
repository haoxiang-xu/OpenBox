# OpenTUI 接入说明与最小交互验收

日期：2026-10-30（America/Vancouver）。2026-11-28 更新。**OpenTUI + Rust 分离后端已进入 C1 实施。** 当前只有本地确定性切片。实际覆盖以[验证记录](validation.md)为准，下面包含后续拟实现能力。

## 1. 接入方式

拟在本仓独立前端目录维护 OpenTUI 应用，以 `@opentui/core` + `@opentui/react` 的同版公开发布包作为外部 npm 依赖，锁文件固定实际依赖。首个研究基线 **0.8.0**；实施时再确认版本并记录升级差异。UI 由 Bun 启动，与 Rust Box Host 是两个进程。前端可用 JS/JSX，使用 OpenTUI JSX runtime；React 经验可复用，PuPu DOM 组件不能直接变成终端组件。

Rust 拥有 session/operation/审批/取消/receipt 等真实状态；UI 只持有只读投影、编辑草稿与展示状态。TUI/headless 调相同的后端接口，不在 UI 里实现第二份 Agent loop、工具执行、模型 SDK、权限决定或凭据读取。

OpenTUI 是 Zig native core 与 JS/TS bindings 的 UI 库，不是 Rust crate；我们消费公开包及其匹配 native assets，**不编写 Rust↔Zig FFI、不复制 OpenCode 私有 `@opencode/tui` 包、不为了套壳实现整套 Codex 协议**。未来外部 harness 的 ACP/Codex adapter 位于 Rust 后端，与 OpenTUI 无直接依赖。

### 本地传输候选的取舍

| 方案 | 取舍 |
| --- | --- |
| Rust 进程内直接链接 UI | 与前后端分离冲突，且 OpenTUI 不是 Rust UI SDK；不采用 |
| 私有 stdio JSON-RPC | 启动简单，但 UI/pipe 生命周期与重连复用 backend 需要另加 supervisor/重附着通道；可用于 adapter 子进程，不作为这版 UI 主通道 |
| **loopback HTTP JSON + fetch SSE** | **最小探针的拟采用方案**；独立 host 存活时可重连、查询原操作；支持正常 HTTP 客户端与 headless，需自己验证鉴权、cursor 和限流 |
| Protobuf/gRPC、远程服务 | 以后出现明确消费者再决定；不阻塞本地交互测试 |

控制使用有界请求/响应；增量投影使用 SSE，JS 端以 fetch stream 读取以便附带鉴权。网络库不是领域 API；具体路由、JSON Schema 和 Rust crate 在动工探针时固定，不在本次安装。v0.1 逻辑协议草案见下表。

Host 只绑定 loopback 随机端口，首次启动从受控 launcher/私有管道提供 endpoint 和会话凭据；不把 token 放在命令行、URL、日志或模板中。不开放通配 CORS，拒绝未知 Origin/Host，所有请求与订阅先鉴权；本地端口不是安全边界，不声称抵御同权限宿主进程。TUI 自己独占终端，Rust/子进程 stdout/stderr 通过独立 pipe 被收集为日志/产物，不写进终端渲染流。

后端生命周期独立于界面。启动者负责监督 host 与退出策略；UI 的 Quit 表示 detach，停止 host/Box 是另一项显式操作。首个探针只承诺**同一 host epoch、内存保留窗口内**的查询/重订阅；host 重启返回 ResumeUnavailable，不能假装 durable resume。durable profile 必须完成 journal/receipt 屏障后才开放。外部 harness 退出与 host 退出分别表达。

## 2. 小接口与 schema 的语义底线

这里只列客户端真正需要的操作；平台 Box 定义/安装/分发不塞进 chat input。

| 逻辑操作 | 必需输入 | 结果与约束 |
| --- | --- | --- |
| negotiate / describe | 支持的协议 major/minor、客户端交互能力 | host epoch、schema 版本、有效 capabilities、保留/大小限制；无兼容 major 拒绝 |
| list/select Box 与 harness | 调用身份、范围；MVP 仅一个预配置目标 | 返回有效绑定与能力；选择不同于安装/启动；后者是单独授权的生命周期命令 |
| open/read session | instance/harness binding、配置 revision | 规范 session ID、原生 ID 映射、snapshot revision、订阅 cursor；权限由服务端解析 |
| submit input / invoke | operation key、session/generation、预期配置、文本或已登记能力参数 | 接纳后的 operation ID；同 key 同 intent 返回原操作，不同 intent 冲突；不能自动重试副作用 |
| respond approval | approval ID、intent revision、session/generation、选择 | 服务端原子验证 pending/权限/有效期；重复响应返回原决定或明确冲突；不以 UI 按钮状态授权 |
| cancel operation | 原 operation ID、scope、原因、控制权限 | CancelRequested 接纳结果；最终 Cancelled/Completed/Failed/Unknown 单独查询，不把 HTTP 200 当已停止 |
| read operation / read artifact | 绑定身份、ID、期望范围 | typed 状态、receipt、受控原文引用；无记录/已过保留窗口/无权限分开，不以路径字符串任意读宿主文件 |
| snapshot + subscribe | session、host epoch、cursor | 原子一致快照和从对应 cursor 之后的事件；gap/epoch 不匹配显式要求重新取快照 |

所有命令至少关联 `protocol_version / request_id / operation_key / instance_id / session_id / generation / expected_revision` 中适用字段；字段适用性按命令固定，不能要求未分配的 ID。事件包含 `epoch / cursor / event_id / session_id / generation / kind / revision`，调用/工具/审批事件再带原 operation、invocation/tool-call、approval ID。ID 与 cursor 按不透明字符串传输，避免 JS 数值精度问题。HTTP request ID 只做关联，不能当权限或幂等键。

版本按协议 major/minor 与 capability 独立协商。新增可选展示字段可兼容忽略；未知可执行命令、必需事件或未支持 schema 显式拒绝/要求升级，不猜测执行。未知可选事件只在协议明确允许且可用 snapshot 补齐时跳过。错误分 `InvalidRequest / Unsupported / PermissionDenied / Conflict / NotFound / ResumeUnavailable / ResourceExhausted / TransportLost / Internal` 等语义；**错误码、CancelRequested 接纳状态与最终 operation outcome 分开**，TransportLost 不能推断 Failed 或可重做。实现时再冻结精确枚举和状态码映射。

当前 C1 切片使用 Host 协议 `1.0`。`POST /v1/control` 接收封闭的 `version`、`request_id` 和带 `type` 的 `command`。实现 `negotiate`、`open_session`、`snapshot`、`submit`、`operation`、`respond`、`cancel`、`artifact`，以及只允许两种确定性引擎的 `select_fixture_binding`。选择绑定要求当前 epoch 和 `binding.revision`。新会话冻结当时的引擎和配置，后续切换只影响新会话，已打开会话继续按原 scope 查询、审批和停止。

会话内操作绑定 `epoch`、`session_id`、`generation`。`GET /v1/events` 按该作用域与 `after` 游标发送 `update` 或 `error`。控制与订阅共享每次启动生成的 Bearer 凭据。可信 launcher 通过专用管道接收有长度和时限的启动记录，再经 FD 3 传给 TUI。Host 的 stderr 单独写入 launcher 管理的临时文件。Host 最多保留 4 个内存会话，每个会话最多 32 个操作和最近 64 条事件。游标过期须重新获取同一会话的快照，满额时仍能查询及结算已接纳操作。全部会话和回执随 Host 退出结束保留。

UI reducer 按 epoch/cursor/revision 合并事实，不用“最后到达文本”判定终态；重复事件幂等，旧 generation 不推进新会话。过载时输出可合并/截断展示但标记 gap，原文保持受控可查。控制/取消/审批保留独立配额与调度机会，队列满返回 ResourceExhausted，不无限堆内存。

## 3. 能直接复用什么

直接复用指公开组件/API，仍需要组合与版本验证，不表示完整 Agent UI 现成。

| OpenTUI 提供 | 我们的用途 | 边界 |
| --- | --- | --- |
| Box、Text、布局 | 页面分区、状态栏、简短提示 | 不复刻渲染/尺寸引擎 |
| Input、Textarea | 单行/多行输入、粘贴 | 提交时机、任务中追加输入规则由合同决定 |
| Select、TabSelect | 预配置 Box/harness 选择、切换视图 | 可选项来自授权后的后端能力，不由 UI 安装任意包 |
| ScrollBox、ScrollBar | 对话、工具事件和证据列表 | 自动跟随/历史位置规则需验证；不能无限缓存全部原文 |
| Markdown、Code、Diff | 流式回答、代码/补丁展示 | 原文来源/引用与显示截断由我们提供；不等于修改文件 |
| 键盘、焦点、renderer 生命周期 | 导航、退出、尺寸变化与清理 | 退出/异常/信号仍测真实 PTY，不能只看快照 |
| Core testing、React test-utils | 内存渲染、按键和组件断言 | 不覆盖真实二进制配对、OS 进程清理或所有终端 |

依据：[公开组件目录](https://opentui.com/docs/components/)、[React bindings](https://opentui.com/docs/bindings/react/)、[测试 API](https://opentui.com/docs/core-concepts/testing/)。本轮不启用动态 UI 插件、音视频、嵌入终端、SSH 或图片渲染。

## 4. 我们需要维护什么

| 自己做的薄层 | 具体职责 | 不应重复实现 |
| --- | --- | --- |
| 协议客户端与会话投影 | 协商/鉴权、snapshot/cursor、错误/重连、有限缓存、原文引用 | SSE/JSON 基础库和 OpenTUI 渲染内核 |
| 对话与工具卡片 | tool-call/Invocation/receipt 关联，并发顺序、状态、原文跳转、证据出处 | 不从文本解析工具执行事实 |
| 审批/取消/状态组件 | 指定 approval ID、允许/拒绝、过期状态、CancelRequested 与最终结果 | 不直接执行工具、不自行授予权限 |
| Box/harness 小型面板 | 版本、有效环境、实际隔离、能力缺口、连接状态 | 不在初版做环境编辑器/镜像仓库/安装市场 |
| Observer/证据视图 | 监听接纳/动作/消费状态，主动与被动的因果链 | 不把只读订阅当可写 hook |
| Rust gateway 与 adapters | 命令验证、真实 operation owner、监督/回执；每个 harness 的协议翻译 | 不强迫外部 harness 接入原生 Agent loop |

OpenTUI 主要节省终端 UI 基础设施，最费心的执行与恢复语义仍由 OpenBox 负责。以组件库为起点能定制接近 Codex/OpenCode 的体验，**没有证据承诺直接获得它们全部产品功能**。

## 5. 最小交互测试范围

首个切片是**一个预配置 Box binding、一个 session、一条可完成任务**；本地离线 Rust 确定性 adapter 输出分片文本、一个可审批工具、可控延迟、引用证据与终态。操作必须真的穿过 UI → transport → Rust 验证/状态机 → event/查询，不由前端 mock 回复。此时不调用真实模型、不运行真实隔离后端，fixture 结果不证明 native/foreign harness 已兼容。

| 测试组 | 必须观察到的结果 | 证明边界 |
| --- | --- | --- |
| T01 正常往返 | 输入 → 接纳 → 分片/Markdown → 工具 pending → allow → 关联 receipt/原文 → Completed | 同一操作在 headless 与 TUI 一致；deny 分支工具效果为零 |
| T02 关联与重复 | 并发两条工具/审批、重复事件、旧 generation、重复/冲突 operation key | 不串卡片、不双执行、不误批准新操作；按 ID 对账 |
| T03 忙时控制 | 流式输出和等待审批期间取消，取消与完成/receipt 竞态 | 输入响应不被输出堵住；先显示 CancelRequested，最终事实由 Rust 确认；迟到回执不改成假成功 |
| T04 断线与查询 | 接纳后丢响应/断 SSE，UI detach 后重连同一 host | 按原 key/ID 查询，不重做；snapshot/cursor 补齐；窗口过期和 host 重启明确 ResumeUnavailable/未决 outcome |
| T05 权限与能力 | 未授权请求/订阅、外来/stale approval、不支持模式、配置 revision 冲突 | 拒绝后无工具效果；UI 展示不可用，不能靠隐藏按钮充当权限 |
| T06 终端交互 | 中文/emoji、长行、粘贴、多行草稿、键盘焦点、resize、滚动历史时新输出 | 文本不损坏；草稿不丢、不误提交；用户看历史时不强制拉回尾部 |
| T07 过载与不可信输出 | 有限大输出、慢读、事件 gap、控制字符、工具 stderr | 内存/帧队列有界；取消可达；展示清洗不改原文；日志不污染协议或终端 |
| T08 生命周期 | 正常退出、渲染/连接异常、可捕获信号、host/子进程退出 | raw mode/鼠标/光标/alternate screen 恢复；UI detach 与 stop 区分；不可捕获 kill 的恢复限制单独报告 |

验证分三层：OpenTUI 内存按键/投影测试、**真实 Bun 前端 + Rust 二进制 + 本地传输**配对、真实 PTY。记录前端锁文件摘要、Bun/OpenTUI/React、Rust binary digest、OS/arch/终端与退出资源证据。首台以 macOS arm64 为实验目标，其余发布平台在实际宣布支持前逐项验证。T01–T08 与 BC-012/013、AC-019/020/023 对应，已有覆盖与未运行项见[验证记录](validation.md)。

后续各自加验：

- **原生 harness**：接入真实 Callable/Observer 与受控文件/工具后再验证效果；summary 多轮保真与任务续做仍走 BC-007，TUI 快照不替代它。
- **外部 harness**：至少一个固定 ACP 或 Codex app-server 的真实 producer/consumer；测握手、工具链、审批、取消/完成竞态、能力缺失与原生 session 恢复。不能只跑我们自写的 ACP fixture。
- **Box 执行后端**：实际语言环境 + MCP/Skill 的固定版本配对，以及声明的文件/网络/进程限制与清理；venv fixture 不替代隔离验收。
- **real API testing 时点**：UI 离线交互通过后，首次原生 genai 两轮工具闭环、真实外部 harness 流/审批，以及 summary 连续压缩续做时分别需要真实模型证据。先固定模型/服务/预算/数据，明确请求数、usage 和费用；本次不触发付费测试。无模型的确定性实际工具/协议测试先做，不以模型回答掩盖传输故障。

## 6. 上游已暴露的坑与升级约束

OpenTUI 研究基线为 v0.8.0 / `738067f47e940dcec3f5aab74868908574335c6c`，MIT，Anomaly 维护、OpenCode 使用；团队/产品使用提高了复用价值，不等于稳定性或长期维护担保。公开 [运行时要求](https://opentui.com/docs/getting-started/runtime-support/)列出 Bun >=1.3.14、React >=19.2.0；Node >=26.4.0 需 experimental FFI，React 无专用 Node CI lane。首版选择 Bun，不能复用当前 PuPu 的 Node/React 版本假定已兼容。

| 一手来源（2026-10-30 读取） | 已观察范围 | 本项目防线 |
| --- | --- | --- |
| [v0.8.0 release](https://github.com/anomalyco/opentui/releases/tag/v0.8.0) | 滚动/帧机制更新，含 ScrollBox 破坏性变更 | 组件与 native 包同版锁定，升级比较公开 API/布局，T06–T08 再验 |
| [#1530](https://github.com/anomalyco/opentui/issues/1530) | 退出后鼠标控制序列相关开放报告；未自行复现 | 真 PTY 测正常/异常退出，记录平台/终端组合 |
| [#1875](https://github.com/anomalyco/opentui/issues/1875) | 慢 stdout/drain 与关闭等待的开放报告；未确认通用根因 | 慢读/退出 deadline/清理测试，监督不能无限等渲染 drain |
| [#1878](https://github.com/anomalyco/opentui/issues/1878) | 超大 frame/输出队列导致绘制停滞的开放报告；未自行复现 | 限制可见窗口/单帧输出、T07，首版不启用图片 |

报告状态不是已确认的本项目缺陷，也不声称已修复。共用研究中 Codex 取消清理、输入/终态竞态等案例继续引用 central-workspace 的原账本，不在这里重建 PR 统计。每次升级维护明确的来源、版本/许可、native assets、运行时与完整产物配对结果；无必要不 fork、不导入整套私有 workspace。
