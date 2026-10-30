# ADR-0004：选择 models.dev 与官方 rmcp，明确三项依赖分工

- 日期：2026-10-25（America/Vancouver）
- 状态：**ACCEPTED / 用户已确认选型；接入 NOT_STARTED，兼容验收 NOT_RUN**
- 前置决定：[ADR-0003：rust-genai](0003-rust-genai-model-access.md)。
- 研究依据：[核心模块复用研究，固定提交 e45c476](https://github.com/haoxiang-xu/central-workspace/tree/e45c476d27161226f4922ec73064d4351fffb301/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/component-reuse-2026-10-25)。

## 采用方式

选择 [models.dev](https://github.com/anomalyco/models.dev) 作为外部模型目录数据源，消费经校验的版本化本地快照；不引入它的 JavaScript 框架，不执行目录中的包名。刷新策略在接入时确定，本次不创建后台更新任务或每次运行联网的要求。

选择 [官方 Rust MCP SDK / rmcp](https://github.com/modelcontextprotocol/rust-sdk) 作为 MCP client/server/transport 的外部 crate，用于连接外部工具，以及在需要时把 OpenBox 能力公开为 MCP Tool。本次不启用服务、启动子进程或建立连接。

genai 继续负责模型调用协议。schemars/jsonschema、HF Tokenizers、Tokio、notify 和数据库仍为候选；选择 rmcp 不表示已分别接受其依赖的全部公共接口或部署方案。

## 三项依赖与 OpenBox 的职责

| 模块 | 上游跟进 | OpenBox 继续负责 |
| --- | --- | --- |
| models.dev | 模型规格、能力、窗口、价格及 provider/host 差异资料 | 数据校验/覆盖、字段出处和 Unknown、本地快照、模型解析及价格信任级别 |
| rust-genai / genai | 其支持的厂商请求、协议转换、流式响应和工具调用表示 | Model Effect、完整预算、原生字段、usage、停止/错误分类与监督结算 |
| 官方 rmcp | MCP 协商、编解码、client/server 会话及受支持 transport | 工具绑定/schema 快照、参数与权限审批、受监督执行、身份关联和 Unknown |
| OpenBox 核心 | 自己的运行语义 | Callable/Observer、Run/Invocation/Effect、Journal、恢复、合法工具链与 compact 安装 |

模型路线：`models.dev 数据 → OpenBox 校验/覆盖 → 固定目录快照 → resolved model/settings → Context/预算 → Model Effect → genai → 厂商服务`。

工具路线：`genai 工具提案 → OpenBox 工具目录/参数校验 → 冻结 intent/按 profile 留账 → 权限审批与派发前复验 → 本地 driver 或 rmcp client → receipt → 结算 → 下一轮模型 view`。本地工具、Job、Delivery 不因此依赖 rmcp。

被动 MCP 入口：`调用方 Agent → rmcp server adapter → 同一命令准入 → Invocation → 能力执行 → 关联结果`。普通 Tool 不创建 Agent Run；显式 Agent.as_tool 才创建独立 child Run。主动策略动作和被动调用共享权限/执行/结算，三项依赖不自行串起另一套 AgentRuntime。

## 目录与模型配置

- 模型固有事实与实际 provider/host/endpoint/协议分开；用户/宿主覆盖有作用域和出处。同名模型不自动共享全部能力。
- 目录有条目不证明 genai 支持，不授权新 endpoint、包安装、凭据转发或工具权限。请求另验本地 adapter 和有效配置；必要能力不支持时明确拒绝/报告限制。
- 快照记录格式版本、来源 revision/content hash、获取时间与字段出处；缺失/不确定保持 Unknown。损坏、未知版本或半更新不替换有效快照，离线、陈旧和失败可见。
- 每次请求冻结模型、host、设置、adapter/目录 revision、预算和价格依据。刷新只产生新 revision，不改已接纳请求或历史 usage/费用；运行中采纳新资料/切换模型须重新解析复验，受影响的 compact 候选沿既有 revision/CAS 处理。
- 恢复使用原请求快照；缺失时明确等待/失败，不静默用最新配置。目录 revision、Run generation、Context revision 分别记录。
- 目录价格是有来源的参考，不自动成为宿主核验价格或实际账单；预算、估算、usage、费用分账并保留核价信任链。模型目录不是工具能力目录，也不是精确 tokenizer。

## MCP 与执行

- 发现/初始化只接纳外部描述，不授权执行。保留 server 来源、协商版本和工具/schema 快照；含义变更须复验，旧审批不自动沿用。
- MCP request/session ID、模型 tool-call ID 和内部 Invocation/Effect ID 分层关联；外部 ID 不构成提交权限，结果经 adapter 校验后成为 receipt。
- MCP 原始 schema、规范 capability schema、provider view 分开；转换后复验，未知 schema 不擅改为 string，未知 ref 不获得任意文件/网络读取能力。
- transport 为 stdio、Streamable HTTP（含 SSE 响应帧）。当前 rmcp 不提供旧版 2024-11-05 独立两端点 HTTP+SSE；旧服务器需代理或另作兼容决定。
- 握手错误终止等待；重连、断流、timeout、Future drop 或取消通知不证明远端未执行/已停止。未知效果不盲重发，沿用 BC-003/004、SEQ-002。
- sampling、elicitation、roots 等反向请求依协商能力与 OpenBox 权限处理；连接本身不开放模型预算、交互或 workspace，无交互入口按既有合同拒绝/等待。

## 版本、许可与验证

models.dev 研究快照为 `205c4d569b6670625f845d018429847f5dea7e3e`；rmcp 研究发布基线为 3.7.0，均非已部署版本。接入时固定实际数据格式、crate 版本/features、平台与兼容矩阵，再验证最终产物对。

models.dev 为 MIT；rmcp crate 声明 Apache-2.0，仓库有旧贡献 MIT 重许可过渡与文档 CC-BY-4.0。实际分发时核所用发布物及 notices，本次不 fork/复制源码。

合同见 [BC-003、BC-006、BC-011、AC-017/018、SEQ-009](../contracts.md)。目录 fixture、MCP 实际 client/server/transport 路径和跨 genai 两轮工具往返全部 **NOT_RUN**；现有 M0 scripted 测试不替代验收。本次不改 Cargo.toml/Cargo.lock，不启动实施阶段。
