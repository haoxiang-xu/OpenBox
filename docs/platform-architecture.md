# OpenBox 平台架构：客户端、Harness 与 Box 环境分开

> **2026-12-03 update (haoxiang-xu/PuPu#549):** the agent/harness ownership on this page is superseded by [goose-architecture.md](goose-architecture.md) and [ADR-0006](decisions/0006-goose-native-foundation.md). Goose is the general agent harness (in 0.2.x only in PuPu dev mode, behind an explicit switch; current features keep their routes); the "native OpenBox Rust harness" below is no longer being extended. Box, environment, Host and isolation boundaries on this page still apply where the new page does not override them.

日期：2026-10-30（America/Vancouver）。2026-11-28 补记。**平台目标按本页推进，C1 进入实施。** 当前可运行的是 OpenTUI 与 Rust Host 的本地确定性切片及旧 Ratatui 实验台。已验证范围见[验证记录](validation.md)。

## 1. 项目要服务什么

**PuPu 是面向多种 harness 的桌面 UI；OpenBox 提供可配置、可调用、可监督的 Box 运行环境；OpenBox 原生 Rust harness 是可放入 Box 的一种引擎。** Agent Builder 用来构建、验证、管理和交付这些 Agent/Box，而不只配置一套固定聊天界面。

Box 的目标是把已配置的 harness、MCP、Skills、语言运行时、依赖与资源策略组成可复现的运行单元，供人使用，也可作为 Tool 被其他 Agent 调用。用户所说的“轻量 Docker”描述使用体验；本轮不决定镜像格式、容器/VM 后端，也不声称现有进程已有隔离能力。

这补全了原有 Unchain → Rust 的模块迁移方向。原有 [Callable/Observer 共享核心](architecture.md)仍成立，明确归属为**原生 harness 的内部设计**。外部 harness 不必重写成我们的 AgentRuntime。

## 2. 平台总图

![OpenBox 平台目标架构](platform-architecture.svg)

[可编辑 Mermaid 源](platform-architecture.mmd)。实线表示控制/调用，虚线表示投影、配置或证据；所有新增模块均为目标职责，并非已部署进程。图中原生和外部 harness 是可选绑定，不是每次都同时运行。

## 3. 三个独立边界

| 边界 | 负责 | 不把什么绑定进来 |
| --- | --- | --- |
| 客户端：PuPu / OpenTUI / headless | 输入、会话、工具/审批/证据展示，按能力发命令 | provider SDK、模型密钥、终端类型、特定 harness 私有状态 |
| Box Host：会话网关、环境管理、进程监督 | 定义校验、实例启动/停止、凭据引用解析、资源/存储配置、适配器选择、状态与产物索引 | 不接管所有外部 harness 的推理循环，不把 UI 存活当执行存活 |
| Harness adapter ↔ 实际 harness | 协商能力，翻译会话/输入/交互/状态/错误，保留原生身份与证据来源 | 不把 ACP、MCP、Codex app-server 或 Box 生命周期混成一个协议 |

隔离后端是 Box Host 的执行接口：可先有明确标记 **host-process / 无 OS 隔离** 的开发模式，未来再选容器、VM 或其他机制。它限制实际可用资源，不是 UI 的一个状态开关。要在启动前比较 requested/effective guarantees；要求的隔离不满足即拒绝，不能静默降级。

## 4. “支持任何 harness”的可执行含义

统一的是经过验证的最小会话与控制界面；具体支持由 adapter、固定版本和 capabilities 决定。不能承诺任意 CLI 都天然有结构化工具链、可恢复会话或审批拦截。

| Harness 路线 | 接入方式 | 必须保留/显式报告 |
| --- | --- | --- |
| OpenBox 原生 Rust | 原生 adapter 调用共享执行核心与按需 AgentRuntime | Invocation/Effect/Run、审批、证据、监听、compact 的完整原生语义 |
| 提供 ACP 的外部 harness | 独立 ACP adapter；官方 Rust ACP SDK 是候选，尚未选入依赖 | 实际协议版本/能力、原生 session/tool ID、取消与恢复限制；SDK 版本不等于协议版本 |
| Codex 等有自有服务协议的 harness | 独立原生协议 adapter，例如 Codex app-server | 会话与 turn、服务端审批、流终态及错误，按固定产物对验证 |
| 仅普通 CLI 的 harness | 后续可评估受监督 CLI adapter | 无结构化能力明确为 unavailable；终端文本不伪装成可靠工具 receipt |

同一 harness 实例只运行自己的循环。外部 harness 的 provider、认证、上下文压缩和 MCP client 默认由它拥有；`genai / models.dev / rmcp` 的既有选型适用于**原生 OpenBox harness 或显式开放的独立服务**，不强行替换外部实现。MCP 是工具接口，不能单凭 MCP 连接完整替代 Agent 会话协议。

内部保存原始协议事件的受控引用与规范投影；事件类别、ID 和 outcome 不靠文本猜。费用/usage 不重复计入原生与外部两套账。外部不提供值时为 Unknown，不填零。额外启动包装 Agent 的行为必须显式请求、单独预算。

## 5. Box 的身份、定义与环境

以下为语义字段清单，**不是已发布 manifest/schema**：

| 对象 | 内容与所有权 |
| --- | --- |
| BoxTemplate | 不可变 revision/digest、格式版本、目标 OS/arch、HarnessRef、环境/依赖锁定信息、MCP/Skills 引用及哈希、资源与隔离要求；安装步骤视作需授权的可执行内容 |
| BoxInstance | template digest、实例 ID、有效配置 revision、执行后端及版本、实际隔离保证、资源/进程 owner、存储绑定、生命周期 generation |
| HarnessRef | harness 种类、产物版本/摘要、adapter 与协议版本、允许启动参数；名字不充当可执行文件路径 |
| Session | 绑定 instance、harness 与有效配置；原生 session ID 与规范 ID 映射，操作者/控制租约和交互能力 |
| Operation / receipt | 独立于 HTTP request ID，绑定 caller、session、generation、操作键与 intent hash；分离执行事实与界面投影 |
| SecretRef / storage binding | 凭据引用和授权范围，运行时解析注入；workspace、临时目录、journal、artifact 各自明确生命周期和权限 |

模板升级产生新 revision；已接纳操作绑定旧有效配置。执行中的依赖或 Skills/MCP 定义变化不无声生效；审批绑定最终 intent 和配置 revision，变更后复验。可复现包含产物、依赖、平台和配置来源，不只固定一个包名。

凭据不写进可分发模板、镜像、日志、示例或导出包。不同 harness 的 Skills 格式/加载规则不自动兼容；安装来源校验和格式适配需逐项验证。MCP 发现、Skill 文本或模型目录数据都不授予工具权限或环境安装权限。

实例生命周期与任务生命周期分开：Created → Validating → Starting → Ready → Stopping → Stopped，失败可进入 Failed。Ready 仅说明环境和握手可用，不说明某任务完成。新 generation 的进程不能接收旧审批。销毁环境前先结算/标记未决操作，并按保留策略移交证据；持久数据不默认跟临时工作目录一起删除。

## 6. 主动、被动与外部 harness 怎么共存

**被动调用 Box**：Agent → Box Tool adapter → 校验 caller/参数/权限 → 登记 Invocation → 调用 Box 内的指定能力或显式委派 harness → 关联结果。普通能力无需创建模型循环；启动另一个 Agent 是明确 delegation，复用 child/预算/取消边界。不能把工具结果中的命令文本再执行一次。

**主动监听**：来源验证 → Inbox 接纳/去重 → policy 决定忽略、合并、延后、调用能力或给指定 harness 提交输入。接纳、动作派发与目标确认消费分别记账。并非所有 harness 支持向运行中会话注入输入；不支持时按配置等待/拒绝或显式另开 session，不能偷偷启动第二循环。

**运行阶段 Observer**：只适用于提供这种受控 hook 的 harness。原生 OpenBox 使用已有 snapshot → proposal → 准入 → effect/receipt；外部无法提供时 capability 为 unavailable。外部只读事件订阅不等于有可写 Observer 权限。

共用 Host 身份、资源约束与观测合同不代表能拦截外部 harness 的每个工具。只有经过 adapter 实测的 mediation 才能承诺应用层审批；否则只能声明实际执行后端的限制，必要审批要求无法满足时拒绝启动。原生授权核心也不能替代 OS 隔离。

## 7. 客户端、Box 和宿主的安全与故障边界

- UI 关闭/断线不等于取消；取消请求不等于执行已停止，进程被杀也不证明外部 effect 未发生。只展示已确认状态，未知结果可查询/对账，不盲重发。
- 多客户端可订阅；修改操作受身份与控制租约约束。审批仅由服务端指定 approval ID、最终 intent revision、session/generation 定位，过期或外来响应拒绝。
- 控制命令与高容量输出分开配额；日志/慢 UI 不堵取消、监督和结算。事件缺口要求 snapshot/refetch，不能补造成功记录。
- 原始 evidence/tool chain、artifact 与受限投影分离；终端清洗与截断只改展示。读取仍验 Box/会话/路径权限，不信任 harness 给出的任意宿主路径。
- 进程树监督、超时、强制终止、网络/挂载/凭据撤销按具体 backend 验证。Python venv、独立目录或 Rust 内存安全不能声明为沙箱。

## 8. 与 PuPu、Agent Builder、既有计划的关系

PuPu 将来可以直接连接外部 harness，也可以连接 Box Host 后使用封装好的 harness；共同消费规范会话模型，特有能力通过明确扩展展示。核心界面不依赖 OpenBox 原生 RunState。桌面端仍经 PuPu 宿主桥接访问系统，不能让 React 直接控制进程/密钥。

Agent Builder 的交付物方向是“Agent 配置 + Harness 绑定 + 环境要求 + 权限/资源策略 + 可验证 Box 定义”。导出格式、registry、签名与分发机制以后单独设计。本轮不改变 PuPu 0.2/0.3 的 Release 范围、#426/#429 合同或已 HOLD 的 UI。

最早验证入口是 [OpenTUI 独立前端](tui-integration.md)，与 headless 使用同一小接口；不等 Protobuf。后续原生迁移、首个外部 harness 固定配对、首个实际隔离后端各自留证据，互不冒充完成。合同见 BC-012–015、SEQ-010–012、AC-019–023。
