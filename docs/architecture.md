# OpenBox 原生 Harness：两种能力模式，一个执行与结算核心

> **2026-12-03 update (haoxiang-xu/PuPu#549):** this page describes the native Rust harness, which is no longer being extended. The current architecture is [goose-architecture.md](goose-architecture.md). The shared invocation core idea carries over as the OpenBox invocation core described there.

**范围更新（2026-10-30）：** 本页与现有 SVG 描述原生 Rust harness 内部，不是整个多 harness Box 平台。
外层 [平台架构与总图](platform-architecture.md)定义 PuPu/OpenTUI、Box Host、环境与外部 harness adapter；
外部 harness 保留自己的 loop，不必实现下面的 AgentRuntime/Observer。新 TUI 已选 [OpenTUI 独立前端](tui-integration.md)。

状态：**目标设计 / PROPOSED，未实施**。整理日期：2026-10-23（America/Vancouver）。当前 Rust 仍只有 M0 scripted TUI；图中的生产模块尚未实现。Python 基线仍是 `d2aa98f54a9daa4862ba4cf529fe12406e380e34`，范围见[核心盘点](core-inventory.md)。

**共用的是能力如何被授权、执行、留下证据并结算的规则。需要推理时，再由 AgentRuntime 使用这套核心。** 主动监听决定“何时、为何行动”，Callable 决定“被调用时做什么”，AgentRuntime 决定“下一步是否需要模型、工具或等待”。它们不共用一个万能上下文、全局锁或强制模型循环。

研究基线：[central-workspace 共享资料库](https://github.com/haoxiang-xu/central-workspace/tree/8f44525d646393c551ea4b093f397a2d887b9c56/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses)（私有，需仓库权限）。通用分析留在那里；本页只记录 OpenBox 的适用判断，并提供关键公开来源。

## 1. 原生 Harness 完整架构图

![OpenBox 目标架构：入口、Callable、按需 AgentRuntime、共享执行核心、证据与恢复](architecture.svg)

[完整矢量总图](architecture.svg) · [详细数据流图](architecture-detail.svg) · [数据流 Mermaid 源](architecture.mmd) · [设计决定与替代方案](decisions/0002-shared-execution-core.md)

总图是可编辑原生 SVG；详细图由 Mermaid 源生成，补全逐项数据连线。实线表示命令、提案或效果回执，虚线表示持久提交、证据读取或只读投影。模块是职责划分，不是预定的 crate、进程或服务数量。

## 2. 四件容易混淆的事

| 事情 | 含义 | 模型请求 |
| --- | --- | --- |
| **Callable：作为 Tool 被 Agent 调用** | 参数和 caller call ID 进入 Invocation，执行具体能力，返回关联结果 | 普通 Tool 不需要；明确提供模型服务的能力按显式 Model Effect 计费 |
| **Agent.as_tool：委派工具** | 先有父 Invocation，再创建独立 child Run；子结果结算到原 Invocation | 子 Agent 按任务需要调用；包装为 Tool 不额外增加模型循环 |
| **外部监听与触发** | Listener 接收，Inbox 接纳，TriggerPolicy 决定忽略、合并、延后或行动 | 不必须。规则可直接调用绑定的能力，需要推理才启动/唤醒 Agent |
| **RuntimeObserver：阶段观察** | 在已有 Run 的 phase 读取 snapshot，提出受限 delta/effect，由核心检查 | 普通回调不需要；额外推理要显式提出、消耗预算 |

SDK、TUI、headless、未来 Python/Protobuf 是接入方式。同一能力可以同时公开 Callable 与 Observer，也可以只支持一种；二者不强制同一参数 schema。Python 的 ActiveCapability/PassiveCapability 命名视角相反，迁移不改变其现有公共 API。

## 3. 真正共用什么

| 职责 | 共用 | 分开拥有 |
| --- | --- | --- |
| 命令准入 | 身份解析、scope、schema、有效配置、幂等接纳 | Tool call、事件、Run input、审批响应是不同种类 |
| 能力实现 | 工具目录、领域能力、受限资源、提案和结果处理 | Callable 参数与 phase snapshot；每次调用的状态与取消范围 |
| 权限与审批 | 最终 intent 校验、approval ID、资源约束、撤销复验 | caller/订阅/委派身份与交互能力 |
| 效果执行 | operation/attempt、发送边界、监督、receipt、Unknown 分类 | 每个请求、进程与子运行的资源 owner |
| 状态提交 | 版本检查、耐久屏障、结算规则、唯一终态 | RunState、InvocationState、EffectState 与各自提交权 |
| 证据和观察 | Journal/Artifact 引用、因果身份、只读投影 | private memory、会话范围；原文、模型 view、展示文本 |
| AgentRuntime | 各入口需要 Agent 时使用同一运行器 | 每个 Run 的目标、待办、上下文、generation 和预算 |

对外先保留少量概念操作：调用能力、启动运行、提交新输入、响应指定等待项、取消、查询/订阅。这是行为合同，本轮不冻结 Rust 方法签名或 wire schema。公共调用方不能伪造内部 effect receipt；插件拿不到整个 live runtime 的可变句柄。

### 已选依赖：资料、模型协议与工具协议各有职责

2026-10-25 的选型见 [ADR-0003](decisions/0003-rust-genai-model-access.md) 和 [ADR-0004](decisions/0004-model-catalog-and-mcp.md)。三项均为 **选型 ACCEPTED、接入 NOT_STARTED、兼容验收 NOT_RUN**；总图继续表示职责，不表示生产模块已经实施。

此处依赖分工适用于原生 harness；封装外部 harness 不自动接管其模型目录/provider/MCP clients。

| 依赖 | 在总图的位置 | 提供什么 | OpenBox 继续负责什么 |
| --- | --- | --- | --- |
| models.dev | 定义/装配与有效配置之前的目录来源 | 模型能力、限制、价格及 provider/host 差异资料 | 数据校验/覆盖、本地版本化快照、Unknown、resolved model/settings；目录不是权限来源 |
| rust-genai / genai | ModelAdapter 内部 | 其支持的模型请求、流式协议和工具调用表示 | Model Effect、完整预算、原生字段、usage、取消/Unknown 与 receipt 结算 |
| 官方 rmcp | Tool 接入及 MCP 效果 adapter 内部 | MCP client/server 协商、编解码、会话与受支持 transport | 工具绑定/schema 快照、参数/权限/审批、监督与恢复；本地 Tool/Job/Delivery 不因此依赖 rmcp |

模型路线：`models.dev → 校验/覆盖 → 固定目录快照 → resolved model/settings → Context/预算 → Model Effect → genai`。工具路线：`模型工具提案或普通 Invoke → 核心准入/审批 → 本地 driver 或 rmcp → 回执/结算`；模型视图需要工具结果时再交回 genai。MCP server 入口先由 rmcp 转成同一命令，普通 Tool 不强制创建 Run。

模型目录与工具能力目录分别持有身份。目录有条目不证明 adapter 可调用，MCP 发现有工具不授予执行权；三项依赖不自行串起另一套 AgentRuntime。

### 对应原有核心职责

| 架构位置 | 盘点单元 |
| --- | --- |
| 定义、目录与装配 | C01 Agent/Builder、C06 Skills/MCP 发现、C17 Character/Policies、C20 配置与运行身份 |
| AgentRuntime / Observer | C02 运行循环、C03 phase/delta/持久屏障 |
| Provider 与能力效果 | C04 Provider、C05 Tool、C14 Retry、C18 Workspace/输入/产物 |
| Journal / Store / 交互 | C07 回执与来源、C08 所有权/持久化、C12 人类交互 |
| Context / compact | C09 编译预算、C10 Trim/Summary/原文回查 |
| Memory | C11 长期事实与治理，和运行状态分开 |
| 组合与长寿工作 | C13 Jobs、C15 Subagent、C16 Workflow：提交命令或效果，复用同一运行器，不各造循环 |
| 观察与投影 | C19 事件、显示、usage/成本 |

这张映射只确定归属，不表示依赖或生产模块已接入。

### 三层状态不能合成一个万能 Execution

- **Run**：一次 Agent 编排，拥有目标、turn、待办和上下文；可 Running、Waiting、Settling，最后形成明确终态。
- **Invocation**：一次能力调用，父 Run 可空；拥有参数、caller、审批和原始 call ID 的对应关系；可以等待交互或 child。
- **Effect**：一个外部操作及其 attempt，区分 intent 已登记、允许发送、开始 dispatch、观察结果、receipt 已提交。

Waiting 不是成功终态；CancelRequested 不是已停止。Run/Invocation 终态区分成功、失败、拒绝、取消，并可引用待对账的 effect。必要效果仍为 Unknown 时不能结算为成功；取消可保留未决引用。EffectOutcome 单独表达远端完成或未知，不能因函数报错就推断远端未执行。

模型 call ID 只是来源关联，不是全局 Invocation ID。run、generation、invocation、operation、attempt、approval、receipt 分别标识；跨入口不靠显示名、cwd 或 role 文本猜归属。

## 4. 三条实际流程

### 普通 Tool 被 Agent 调用

调用 Agent → Tool adapter → 登记 Invocation → 校验最终参数和权限/审批 → 能力执行 → receipt/typed outcome → 返回相同 caller call ID。

不创建 OpenBox Run，不编译模型上下文。纯计算、只读且可重做的调用可选显式 ephemeral profile；需要恢复保证时选 durable profile。两者都执行身份、授权和结果校验；ephemeral 不承诺进程退出后恢复。

普通 Tool 返回的 JSON、文本或 tool_calls 字段是结果数据，不会隐式变成下一批命令。
准入前的参数解析/提案只做纯计算。实际 IO 型 handler 由已授权的 driver 调用；现成工具可包装成一个明确的 effect，
不要求先改写成新的规划框架。受限资源端口校验实际访问，不能在审批前借“准备结果”执行副作用。

### 主动监听后行动

以“关注指定目录变化”为例：

1. Listener 构造带 source/event identity、subscription revision、payload ref 的 envelope；引用明确指向不可变快照、可过期附件，还是“重读当前状态”的失效通知。
2. Inbox 去重并接纳，限制事件数、总字节、单事件尺寸及磁盘增长。
3. TriggerPolicy 先做本地过滤、有限合并和预算判断，选择忽略、延后、通知、调用绑定能力、向已有 Run 交输入或启动 Run。
4. 计算差异/归档可直接走 Callable；需要推理才进入 AgentRuntime。
5. 工具动作仍经过共同 gate，执行与投递分别结算；事件内容或模型判断不会新增权限。

外部负载不能指定任意工具、目的地或 workspace；可行动范围由可信配置绑定。策略若选模型分类，它也是有费用、可取消的 Model Effect，不藏在 Listener heartbeat 中。

### 已有 Run 到达观察阶段

Run owner 到达 phase → owned snapshot + 受限能力 → Observer 提出 delta/effect → phase/base revision/权限/预算 gate → reducer 接纳 → 必要时执行效果。

确定性观察按声明次序执行，后一个看到前一个已接纳的新 snapshot。异步观察经 receipt 恢复，不持控制锁等待。每个 phase 明确允许的提案、错误/超时策略、取消短路；核心拥有持久屏障，普通 Hook 不替换 suspend_persist/finalize_persist 的语义。后续动作排队或形成提案，不在回调栈递归进入 Run。

## 5. 监听可靠性：接收、消费、完成是三条账

| 记录 | 证明 | 不证明 |
| --- | --- | --- |
| 源 cursor/ACK | 已耐久接纳，或按来源合同永久拒绝并留记录 | 模型已看到、任务已完成、通知已发出 |
| 目标接纳/消费记录 | 直调能力由 Invocation 确认 activation；Run 以 input consumed checkpoint 确认消费 | 所有后续工具成功 |
| Effect/Delivery receipt | 对应操作观察到的结果及提交状态 | 其他操作成功或整项任务语义正确 |

顺序：**Inbox 唯一键 + Pending 留存 → 源 ACK → 策略决定与可恢复派发 → 按动作分流。** 忽略记录结清原因；延后保留可发现的到期工作；直接能力由 Invocation 耐久接纳 activation 后执行/结算；交付 Run 才走 input 接纳与 consumed checkpoint。通知也由受控 Delivery Effect 结算，不虚构 Run。

累积 offset 只推进连续已耐久接纳的前缀；e2 先到不能跳过未接纳的 e1。批量 ACK 遵循实际来源合同。决定结清与动作可恢复之间不能留空档：同 Store 原子转换 Pending→决策/outbox；跨资源保留可恢复 Pending，直到目标已有幂等耐久接纳凭据。远程来源仍是重派+幂等，不承诺跨资源原子或任意远端 exactly-once。内存通知负责唤醒，Pending/outbox 保证重启后可发现工作。

需要保留的 payload 必须在 ACK 前耐久接纳，或引用具备匹配 retention 的可靠对象；引用失效明确报 gap/失败。若事件只是失效通知，恢复后读到的是当前文件状态，不能声称还原了每次历史变化。
耐久 Inbox 的派发必须获得目标可恢复、可去重的接纳凭据；目标只提供 ephemeral 调用时应保留 Pending 或拒绝该保证，不能把它当耐久交付完成。

原始事件去重与每订阅 action 去重分开，同一事件可合法触发两个订阅。相同 identity 而 payload hash 不同是冲突。重连 connection generation 不进入稳定去重键；只有来源实际重置 ID 的 epoch 才按来源合同加入。subscription revision 用于撤销 fencing，不让旧事件因配置变更被当成新事件。

| 目标 Run 状态 | 交付行为 |
| --- | --- |
| 不存在 | 策略显式允许时创建，activation 唯一键防双开 |
| Running | 交给已有 owner 的输入队列，在安全点消费 |
| Waiting | 只有匹配等待合同的响应可恢复；无关事件排队/另作决定 |
| 已完成/失败/取消 | 返回已有终态；新任务显式创建新 Run |
| 删除/tombstone | 迟到事件不能复活 |

策略读状态后仍可能发生竞争，核心以 generation/CAS 再验，冲突后重新决定，不由 Listener 另造 writer。文件 watcher 无天然可重放游标，离线/overflow 后重扫并暴露 gap，不能宣称关机期间不丢事件。

**反馈循环另设防线。** 改文件、平台镜像自己的回复都会生成新 event ID，单靠去重无效。保留 origin、causation/root lineage、可得的 own-message 标记；策略明确是否响应自身效果，限制每 root 的触发次数、合并窗口、成本和无进展次数。来源不回传因果标签时只能启发式抑制，不能承诺普遍无循环。

## 6. 共同的执行、审批与取消

登记 owner → 受限 snapshot/纯提案 → 校验并冻结最终 intent → 按 profile 保存 intent/审批待办 → 审批决定与权限复验 → supervised dispatch → receipt 校验 → 提交并发布下一步/终态。

durable profile 先提交冻结 intent 和 approval 待办再暴露等待；批准后记录决定并复验，才允许派发。ephemeral 的待办只在内存，不声称重启可恢复。

冻结实际参数、目标资源、operation 和有效 policy revision。审批后修改实际动作须重验并按需重新审批。有效权限取 caller、能力、runtime、订阅/委派上限的交集；排队后撤销在效果准入再次检查。

headless/Tool 协议显式声明是否支持等待与交互回传。预授权允许则执行，否则拒绝或可恢复等待；不默认批准，不向不存在的 stdin 无限等回答。

每个 Run/Invocation 只有自己的状态提交者，不同 owner 可并发。owner 不持 run/session/catalog 控制锁 await 网络、工具、用户、Hook 或 child。IO 在 driver 中运行，receipt 带身份回流。数据库提交也有界；未确认提交不发布耐久成功，Store 不可用则停止新增派发并暴露 degraded/backpressure，不能把后台写日志当事实提交。关键取消/停止的通道和额度独立于普通数据队列。

先登记可寻址身份再 await setup；取消后停止新派发、推进 generation/fence，通知 owned 工作，监督 close/drain/reap/join，再结算本地状态。已开始的阻塞任务或远端效果可能无法立即停止，必须保留 Unknown/待对账；timeout/drop 不是强制终止。

旧 generation 的合法迟到 receipt 可作为原 operation 历史事实接纳、用于对账，但不能推进当前 Run、安装旧 summary 或改写终态。只限制 retained bytes，仍需排水和回收；不能因 UI 不再读取输出就堵死 child。

关键资源 future 必须声明 Drop/abort/shutdown 路径：同步归还 lane/lease 或显式 discard，资源归还不能依赖 detached 异步 cleanup 得到调度。Unknown 或终态不等于资源已释放；仍活跃工作继续受监督并占对应额度，或显式移交。实际本地资源关闭后可释放其 permit，远端未知另保留对账义务和限制，不能把二者混为无限持有本地连接。

## 7. Agent.as_tool：同一个运行器，独立状态

**父 Run → 父 Invocation/delegation operation → 子 Run → 子调用/模型效果。** 先登记 child identity 与父 WaitSet 再启动。child 独立 journal/generation，只取得明确选出的输入、指令与有权读取的 evidence refs，不共享父消息列表、审批槽或 memory owner。

父方 Waiting 时仍能接收取消、审批和完成回执：

| 资源 | 等 child 时 |
| --- | --- |
| 调度执行 slot / 通用 Tool worker permit | 释放；委派存续不占叶子工具唯一 worker |
| 实际外部请求/进程额度 | 保留至该 effect 结算或显式移交 |
| 资源唯一性 lease | 不自动释放；显式转移、受控借用，或拒绝冲突 |

首版拒绝 child 写祖先占有的同一运行会话，限制委派深度/预算。新建 child ID 不会消除同 writer 自等待。等待采用“状态快照 + cursor”或登记后复查，防 child 订阅前已结束。

恢复找原 delegation/child/receipt，不重新调用 Agent.as_tool 再建 child。子结果只是数据，只结算到原 Invocation，不扫描其中的工具结构二次执行。子审批是同一待办的投影，不在父层复制审批对象。父取消传播至 owned 后代；独立 durable Job 如需移交必须显式留记录，不能用 detach 偷渡。预算按父保留/子分配，usage 按 effect 身份汇总一次。

## 8. 上下文、证据、Memory 分工

| 数据 | 责任 |
| --- | --- |
| RunState/obligations | 目标、未完成事项、input consumed、等待项和结算状态 |
| Journal + Artifact | 接纳的消息/调用/回执、原生 metadata、原文与出处；大结果按权限分页回查 |
| Context view | 某次 resolved model/settings 下真正发送的消息、schema、证据与预算 |
| Memory | session/长期事实、候选和来源治理；不自动把任意结果写成事实 |
| Display/telemetry | 可截断、脱敏的只读投影；丢展示帧不丢执行事实 |

Provider 的 opaque reasoning、native metadata、call/batch 身份不能扁平为文本。兼容转换只作用于 provider view，转换后再校验；未知 finish/error 不默认成功。字节流先组帧再解码，裁切明确 bytes/char/grapheme/token 单位；测试验证内容保真，不只验证不 panic。

2026-10-25 已选择 **rust-genai / `genai`** 作为统一模型接入库，见 [ADR-0003](decisions/0003-rust-genai-model-access.md)。模型 adapter 复用其厂商协议与流式处理，将事件映射为 OpenBox 的 intent/receipt；权限、工具执行、取消监督、Journal、预算和 compact 安装仍由 OpenBox 持有。各需要模型的入口使用同一实现，普通 Tool 和 Trim 不增加模型请求。接入尚未开始，原生字段及两轮工具往返仍须实际验证。

**目录只产生新的配置依据。** models.dev 数据先成为带来源、格式版本、revision/content hash 和字段出处的本地快照；Context compiler 读取已解析配置，不逐轮直接查远端。provider/host/协议、用户覆盖与 genai 支持分别验证，缺失保持 Unknown。损坏、未知版本或半更新不替换有效快照。

每次请求固定模型、host、设置、目录/adapter revision、预算与价格依据；刷新不重写已接纳请求或历史 usage/费用。运行中采纳新资料/切换模型须重新解析复验，受影响的 Summary 也受 source/config revision 与 generation/CAS 限制。恢复缺原快照时明确等待/失败，不静默换最新资料。参考价格不自动成为宿主核验价格或实际账单，tokenizer 和多模态精确计数仍待单独选型。

预算覆盖实际请求的 instructions、工具 schema、附件/图片、原生字段、输出 reserve 和增长余量，固定开销只算一次。估算、实际 usage 和费用分开。

### 两种 compact，共用同一证据底座

- **Trim**：按完整合法的 exchange/依赖边界选保留后缀；可在已验证单调的成本上二分定位，之后检查最终完整请求。零模型请求；不能只截最后 N 条，二分也不自动保证工具链合法。
- **Summary**：显式 Model Effect，记录请求/usage、实际送入的 source IDs/range、原文引用、未完成事项与原生上下文要求。额外请求及费用可见。

压缩替换模型 view，不删除 Journal、不改完成事实、不用 Memory 代替恢复状态。产物安装前复核 generation、source/config revision、覆盖范围和取消；一并提交有效 view、cursor、baseline/配置重注入状态。第一版严格 revision/CAS，冲突丢弃或重新决定；未来若允许并发追加后缀，须另证范围未变并原样保留后缀。

保留旧摘要覆盖关系，不能只总结近期消息而忘掉前轮摘要。原文回取权限和 retention 必须真实可用；TUI 能显示链接不等于 Agent 能取回原文。artifact 重放幂等不等于模型请求/费用幂等。压缩失败、相同 prompt 反复超窗、无语义进展均有次数与成本上限。

语义验收需至少三轮连续压缩，期间改口、失败工具、新证据，并在压缩后完成可核验任务；不只看文本相似度或引用存在。

## 9. 研究怎样改变本设计

以下是**目标约束，未实施/验收**。案例证据深度仍以共享账本为准；报告和未合并提案不会被升级成确认修复。

| 提前规避的坑 | OpenBox 目标约束 | 研究依据与限制 |
| --- | --- | --- |
| 多入口装配/授权不一致 | 共用准入和结算，交互差异显式声明，普通工具不强制开 Agent | AH-014/016；GOOSE-037 为 open 报告，仅作风险输入 |
| ACK、consumed、任务完成混为一谈 | 三条账，Inbox/outbox 可恢复，同 Run 状态路由 | AH-007；[IRONCLAW-037 / #3686](https://github.com/nearai/ironclaw/pull/3686)，已读最终 diff/测试源码，未运行 |
| 锁合法却死锁，父子抢唯一 slot | 短控制锁、owned snapshot；等待释放调度额度，lease 单独处理 | AH-005；[GOOSE-001 / #7832](https://github.com/aaif-goose/goose/pull/7832)；父子 slot 场景是派生验收，不冒充同一事故 |
| child 先结束后订阅、取消只丢 handle | 状态+cursor；先登记 owner；任务树监督与迟到结果隔离 | AH-004/006；[CODEX-013 / #13248](https://github.com/openai/codex/pull/13248)、[ZEROCLAW-005 / #11298](https://github.com/zeroclaw-labs/zeroclaw/pull/11298) |
| headless 或委派扩大权限 | 精确审批与最终 intent 绑定，有效权限取交集 | AH-009；[GOOSE-011 / #7915](https://github.com/aaif-goose/goose/pull/7915)的具体最终分支，不扩大为严格 only-Auto 保证 |
| resume 重做已完成工具 | 逐 operation receipt；Unknown 不盲重发 | AH-001/007；RIG-025、IRONCLAW-008；产物幂等不等于推理/并发幂等 |
| 单 writer 原子但资源释放被饿死 | 有界事务，控制面额度、显式健康与背压 | AH-012；[IRONCLAW-018 / #6935](https://github.com/nearai/ironclaw/pull/6935)，Drop 异步 rollback 持 writer 案例 |
| 压缩丢目标、取消后装旧摘要 | 原文/obligation 独立，版本化安装，三轮后任务续做 | AH-002/003；[CODEX-001 / #12252](https://github.com/openai/codex/pull/12252)、[RIG-009 / #2846](https://github.com/0xPlaygrounds/rig/pull/2846)；不同 compact 时点的 baseline 规则不混同 |
| 不 panic 却丢中文，原生工具链失真 | 文本单位与无损 view；两轮 provider 工具往返 | AH-010/011；FORGE-009 连续修复、ZED-001 测试范围 |
| async/Drop 被当自动资源保证 | 声明 executor/线程/feature 合同；监督阻塞、排水与回收 | AH-012/013；CODEX-027、ZEROCLAW-001；future 大小与执行栈、debug/release 分开测，不照抄阈值 |

## 10. 设计验收与实施边界

本轮不新增生产代码、依赖或迁移承诺。未来真实切片至少证明：

1. 同一确定性能力由普通 Tool 与 Observer/策略动作触发，授权、审批、receipt/错误一致，模型请求为零。
2. 慢工具与 setup 中取消、拒绝、重复/外来回执、迟到成功均按身份与唯一终态处理。
3. child 接入时，额度为 1 不自锁、祖先会话重入被拒、先完成后订阅不挂住、重复恢复不双开。
4. 第一种真实 Listener 验重复/乱序、接纳后崩溃、重派、状态竞争、撤销、效果回流及满队列时停止；consumed 与源 ACK 分别核验。
5. Context 先验 Trim/工具链/原文回取，Store 就绪再验 Summary 安装事务与真实多轮任务保真。

M2 可明确为不承诺 restart 的受控实验；若开始提供可恢复的真实写工具，最小 intent/receipt/Unknown 留账和提交屏障随它交付，不能统统等 Memory/Jobs 阶段。

TUI/headless 走同一命令接口；显示输入、提案、权限、证据、receipt 与状态。协议接入后另验真实 producer/consumer 产物对。合同见 [BC-003–011、SEQ-002–009、AC-005–018](contracts.md)，生产验收全为 **NOT_RUN**。

模型协议已选 genai，目录数据源已选 models.dev，MCP 协议已选官方 rmcp；实际数据格式/版本/features 待接入验证。其他 crate、actor 框架、数据库、队列产品、OS sandbox、gRPC/PyO3 尚未冻结。先同进程、小接口、实际 adapter；第三方库逐组件验证，沿用[复用评估](reuse.md)。SDK 不偷偷创建/嵌套全局 async runtime；同步 facade 若需要，单独定义线程与阻塞合同。Python/PuPu、旧数据库、已 HOLD 的 UI 工单保持各自交付路径。
