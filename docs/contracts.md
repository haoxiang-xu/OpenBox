# 接口、边界与行为对照

本轮没有改动 Python/PuPu 的 producer 或 consumer。以下区分 M0 已实现接口和后续设计合同。
Python 与 Rust 的持久化、provider wire、Protobuf 尚未做兼容性承诺。

## BC-001：实验台 → 本地场景驱动器（M0 已实现）

- Producer：终端按键或 headless 测试；consumer：同一 `App`。
- CLOSED 输入：场景选择、step、approve/deny、reset、quit。状态为 Ready/Running/
  AwaitingApproval/Completed/Denied。未知按键无动作；当前没有 JSON/wire 解析。
- 输出：只读 trace、状态与模拟写计数。没有外部副作用、磁盘状态或模型请求。
- 身份：fixture 内固定 run/call/source ID，仅用于查看因果关系，不是安全或持久身份。
- AC-001/AC-002：Agent Tool 调用和 Observer Hook 两种 fixture 达到同一审批点；提前 approve 无效；deny 后不能通过迟到 approve
  继续；step 不能跨过等待；重复 step 不增加模拟写。
- AC-003：按键驱动后的屏幕经 Ratatui TestBackend 验证；真实 PTY 退出恢复终端。
- AC-008：被动 fixture 从 `agent.tool_call` 到 `tool.return` 保留相同 caller call ID；
  仅证明实验 trace，不证明真实 Tool schema、分派或 Python 协议兼容。

## BC-002：未来 Python ↔ Rust（DESIGN_PENDING，未实现）

Producer/consumer 将分别是 Python facade 和 Rust runtime adapter，双向传输请求、事件与结果。
优先先比较 **Protobuf 编码 + 简单长度 framing** 和 **Protobuf + gRPC** 的实际需求；
Protobuf 是序列化，不自动规定 gRPC。进程内 PyO3 也作为备选单独评估。

VERSIONED 外层至少需要 request/session/execution 身份、消息种类、协议版本/能力；具体 key set
和 `.proto` 在领域类型稳定后冻结。领域数据先成为规范表示，再投影到 wire，不能直接序列化
任意 Rust struct/Python dict。ID 使用明确的跨语言表示；数值范围、null/缺省、顺序、Unicode、
bytes、时间和取消都需规定。未知版本/身份、超长帧、截断帧、重复响应须明确拒绝。

AC-004（NOT_RUN）：用真实 producer 编码，独立严格 consumer 解码；双向、未知字段/版本、
错身份、取消、背压、子进程退出与 exact artifact pair 测试。TUI 通过不能代替这一项。

## BC-003：未来 IO driver ↔ provider / 工具（DESIGN_PENDING）

模型侧已选择 genai adapter（[ADR-0003](decisions/0003-rust-genai-model-access.md)），MCP 协议侧已选官方 rmcp（[ADR-0004](decisions/0004-model-catalog-and-mcp.md)）；接入与本节验收仍未开始，所选库不替代以下合同。

核心发出 typed intent，adapter 执行并返回 typed receipt。规范表示保留 call ID、参数、
原始结果、usage、原生 provider extension 与错误分类。provider 原生数据可按显式 extension
策略 OPEN；决定执行/重试/审批的状态为 CLOSED/VERSIONED，不把未知状态解释成成功。

审批绑定最终参数、资源、operation 与有效 policy revision；durable intent/approval 待办在暴露等待前提交，
批准决定记录并复验后才派发。改变实际动作须重新校验和按需审批；ephemeral 待办不承诺重启恢复。
无交互入口明确支持预授权、拒绝还是等待，不向不存在的 stdin 等回答。外部调用方不能伪造内部 receipt。
AC-015（NOT_RUN）：测试原生工具两轮往返、Unicode 分块与内容保真、真实 adapter 的 executor/线程要求、
保留输出上限后的持续 drain、取消/close/reap/join；分别报告 future 大小、实际执行栈和 debug/release。

AC-005（NOT_RUN）：真实 provider wire、流式中断、工具并行/顺序、审批意图冻结、取消与
发送后未知结果。先用严格 fixture 验证，再用真实模型验证需要模型参与的路径。

rmcp client 在初始化/能力协商成功后才接入可调用态。支持 stdio、Streamable HTTP（含 SSE 帧）；
旧版独立 HTTP+SSE 需代理或另作兼容决定。保留 server/协议/工具/schema 快照与 scoped wire ID，
关联内部 Invocation/Effect，不让外部 ID 直接提交 receipt。发现不授予执行权，工具含义变化不沿用旧审批。
MCP 原始 schema、规范 capability schema、provider view 分开且转换后复验；未知 ref 不获得任意 IO 权限。
重连、timeout/drop、断流与取消通知不证明远端停止或未执行；恢复/重试沿用 BC-004/SEQ-002。
sampling、elicitation、roots 等反向请求需明确协商与授权，不因连接而开放预算、交互或 workspace。
AC-018（NOT_RUN）：实际 rmcp client/server 两方向；握手错误且 SSE 保持打开、旧版本/schema 协商、
工具列表变化、无交互、stdio 与实际 HTTP session 路径；取消/断流/迟到回执、Unknown 不盲重发。
再用选定 genai/rmcp/外部 server 产物组合做两轮模型→工具→模型往返，核 ID、原生字段与费用不串账。

## BC-004：未来运行状态 ↔ Journal / Store（DESIGN_PENDING）

持久表示需要版本、generation/attempt/operation/receipt 身份、序列、事务/CAS/lease 规则和
来源摘要。是否复用 Python DB 格式必须单独决定；未决定前只能使用独立命名空间。
Rust 与 Python JSON/Protobuf 编码不同，不能直接假设哈希或 round-trip 等价。

每个 Run/Invocation 独立提交权；逐 operation 留 intent/receipt。durable profile 的提交未确认不得发布耐久成功。
ephemeral profile 显式不承诺 restart，不改变授权/身份规则。真实写效果若承诺可恢复，最小留账随之实现，
不能等到完整 Memory/Jobs。合法迟到结果可归档/对账，不推进过期 generation，也不翻转终态。
必要 effect Unknown 不得结算成功；实际资源额度按资源生命周期释放，不按 Run 终态自动释放。
关键资源 future 的 Drop/abort/shutdown 同步归还 lane/lease 或显式 discard，不能依赖 detached 异步 cleanup
才恢复关键资源。仍活跃工作受监督、保留对应额度或显式移交；本地资源已关与远端仍未知分别留账。
AC-016（NOT_RUN）：并发首次初始化、CAS 冲突后重读重决策、busy 与损坏分类、长读/日志占 writer、
heartbeat/取消/释放活性、部分兄弟工具已完成、receipt 后 checkpoint 前崩溃，以及发送后结果未知。
另验 drop 未提交 transaction 后同 task 立即可写且原写未生效，abort/shutdown 无遗留关键 lease。

AC-006（NOT_RUN）：崩溃在 effect 前、发送后、receipt 写前/后、checkpoint 前/后；
冷重启、重复响应、外来回执、删除/重建存储、回退与迁移。任意远程效果不能泛称 exactly-once。

## BC-005：未来 Listener → Inbox → 核心（DESIGN_PENDING）

Producer 为 listener adapter；consumer 为 Inbox/TriggerPolicy，再交共同命令准入层。
VERSIONED envelope 包含 source/event identity、source epoch（仅来源 ID 真正重置时）、subscription revision、
发生/观察时间、payload ref、origin/causation；负载 OPEN 与否按来源定义。重连 generation 不进入稳定去重键。
同 identity 不同 payload hash 是冲突；原始事件与每订阅 action 分开去重。
payload 明确快照、可过期附件或失效通知。需保留内容在 ACK 前耐久接纳或可靠保留；引用失效产生明确 gap。
失效通知恢复只重读当前状态，不承诺每次历史变化都可还原。

源 ACK/cursor 确认耐久 Inbox 接纳，或按来源合同永久拒绝并留记录；累积 offset 只推进连续前缀。
忽略/延后分别留结清原因/可发现的到期工作；直调能力由 Invocation 耐久接纳 activation；只有 Run 输入
走 consumed checkpoint。执行与 delivery 另留结果。Pending→决策/outbox 同 Store 必须原子转换；
跨资源保留可恢复 Pending，直到目标有幂等耐久接纳凭据。重派+幂等不承诺 exactly-once。
非可重放 watcher 暴露 gap/重扫，不能虚构离线游标。
目标若仅支持 ephemeral 接纳，不得把它当作耐久交付凭据；保留 Pending 或明确拒绝该保证。
Running 目标只向已有 owner 交输入；Waiting 按等待合同匹配；终态/删除不能被迟到事件复活。
排队后的 scope 撤销在效果准入复验，外部事件和模型判断不增加权限。

AC-007（NOT_RUN）：同一事件重复/乱序、离线游标补齐、不可补齐本地事件、队列满、
订阅撤销与取消。不以模拟按键证明真实 watcher，也不承诺关机期间零丢失。

AC-014（NOT_RUN）：Inbox 接纳后/策略前崩溃、outbox 重派、ACK 连续前缀、相同事件两订阅、
同 Run 同时唤醒与状态竞争、效果回流产生新事件、root 触发预算、满队列时停止与 heartbeat。
另验决策已写但 outbox 尚未写时崩溃、payload 引用过期、失效通知与快照语义、无 Run 的直调/忽略/延后落点。
因果标签不可得时只声明启发式防循环，不声称普遍保证。

## BC-006：未来 Callable / Observer → 能力结果（DESIGN_PENDING）

Callable 从 Agent/策略绑定的能力分派取得参数与调用身份；RuntimeObserver 从已有 Run 的 phase 取得 snapshot。
外部事件先走 BC-005 的 TriggerPolicy，不直接伪装运行 phase。
具体参数 schema、允许的 delta 和 phase 需在 M1 固定 Python 样例后定义。二者共用受控结果处理，
不让 Hook 直接绕过审批或持久屏障。观察回调不隐式新建一次 Agent.run；普通 Tool.invoke 也不要求
子 Agent。Agent.as_tool 的子运行单独保留父子身份、状态、continuation 与交互请求。

AC-009（NOT_RUN）：分别对照 Python Tool.invoke、RuntimeHook、Agent.as_tool；覆盖调用与回执关联、
合法/非法参数、无模型的普通工具、phase 顺序、delta 应用、子运行完成/等待/失败与取消传播。
目前 Rust 仅有 BC-001 的 scripted 场景，不以它代替真实 conformance。

若作为 MCP server 公开能力，rmcp 请求先映射为同一命令准入/Invocation；普通 Tool 不创建 Run，
显式 Agent.as_tool 才建 child。选择 server 支持不自动启动服务/开放端口；本地与 MCP 入口共用授权和结算。

## BC-007：未来 Context compiler / compact ↔ Journal 与模型视图（DESIGN_PENDING）

原始证据、运行 obligations、模型 view、Memory、展示投影分别持有身份。Trim 按合法 exchange/依赖边界选后缀，
成本可证明单调时才二分，最后检查完整请求；不请求模型。Summary 是显式 Model Effect，绑定实际送入的
source IDs/range、revision、config、generation、原文引用和 usage。保留旧摘要覆盖关系。

第一版严格 revision/CAS 安装；冲突、取消或过期产物不得覆盖有效 view。安装同步更新 cursor、baseline、
配置重注入状态；原文回取权限和 retention 需真实可用。原文与完成事实不因压缩删除或改写。
AC-010（NOT_RUN）：至少三轮压缩夹新证据、用户改口、失败工具及重启；验证工具配对、native metadata、
未完成事项、原文回取、实际任务产物和模型请求/费用。单独核取消后迟到摘要、双 writer、模型/config 变更。

## BC-008：未来能力提案 ↔ 共同准入/结算核心（DESIGN_PENDING）

普通 Callable 拥有 Invocation，不强制创建 Run/Context。phase Observer 只取得 owned snapshot 与受限 handles，
提出允许的 delta/effect；不能直接改 RunState、批准自己或伪造 receipt。phase/base revision/generation、
参数与权限校验后才接纳；持久屏障由核心拥有。外部 I/O 和递归 dispatch 不在控制锁内执行。

AC-011（NOT_RUN）：同一确定性能力分别由普通 Tool、Observer/策略触发，授权、审批、outcome 与关联规则一致，
模型请求为零；未知提案、错 phase、旧版本、越权、回调重入被拒。单 run 串行提交但慢 I/O 不堵控制面。

## BC-009：未来 Agent.as_tool ↔ child Run / 父 Invocation（DESIGN_PENDING）

先登记 delegation operation、child identity 和父 WaitSet 再启动子方。子方独立状态、journal、generation 和
资源范围；权限取交集。等待采用状态快照+cursor或注册后复查终态，通知不承担事实持久性。
等待释放调度/通用 Tool permit，实际效果额度和资源 lease 分别保留、移交或拒绝冲突；首版拒绝祖先会话重入。

child 完成只结算原父 Invocation，不扫描其输出再执行工具。恢复找已有 child/receipt，不新建第二个子运行；
子审批是同一对象的投影。父取消传播 owned 后代；异步清理受监督，迟到回执仅归档对账、不推进已取消父方。
AC-012（NOT_RUN）：global/Tool 额度为1、同 session 重入、child 先完成后订阅、启动失败、并发两条审批、
父初始化中取消、child 完成至父提交之间取消、重复恢复不双开/不重做、usage 不在父子重复累计。

## BC-010：未来领域状态/事件 ↔ TUI、headless 与接入 adapter（DESIGN_PENDING）

展示与 telemetry 是带 cursor 的只读投影；慢消费者可丢展示帧并补状态，但关键执行事实不依赖它。
RuntimeObserver 使用 BC-008 的提案通道，不能与只读订阅混为同一接口。TUI 的操作通过受验证命令回入，
订阅断开不隐式取消/移交执行权；这些行为需显式合同。终端控制字符与展示截断不修改原始证据。
AC-013（NOT_RUN）：同一生产接口由TUI/headless调用；断线/重订阅、乱序/滞后、终态后迟到帧、无交互能力、
foreign caller、展示注入均不改变执行事实。TUI fixture 通过不替代真实协议 producer/consumer 测试。

## BC-011：未来 models.dev → 本地目录快照 → 有效模型配置（DESIGN_PENDING）

models.dev 是数据来源，经受支持格式解析/校验/有作用域覆盖后生成本地快照；保留来源 revision/content hash、
获取时间、格式版本与字段出处。未知/缺失为 Unknown；损坏、未知版本或半更新不替换有效快照，离线/陈旧可见。
模型固有信息与 provider/host/endpoint/协议分别解析；目录不证明 genai 支持，也不授权新 endpoint、
包安装、凭据发送或工具执行。调用前另验 adapter 能力、有效配置与权限。
冻结请求绑定模型/host/设置、adapter/目录 revision、预算与价格依据；更新不改已接纳请求或历史 usage/费用。
运行中采纳新配置须重新解析复验，相关 compact 候选按 BC-007 fencing/CAS。恢复缺原快照时明确等待/失败。
参考价格、宿主核验价格、预算估算、实际 usage 与费用分账，目录更新不取代既有核价信任链。
AC-017（NOT_RUN）：目录 fixture 覆盖同模型多 host、缺失/未知字段、目录声称但 adapter 不支持、格式错误、
离线/陈旧/损坏更新、有作用域覆盖、旧请求快照、恢复缺快照和价格/usage 分账；更新不扩大权限或改发送对象。

## BC-012：未来 OpenTUI / headless ↔ Rust Box Host（DESIGN_PENDING）

选型见 ADR-0005，细节见 [tui-integration.md](tui-integration.md)。首个探针拟用仅 loopback 的有界 HTTP JSON
命令 + fetch SSE；独立鉴权、major/minor 与 capabilities、host epoch、session/generation、operation key、
intent hash、approval revision 与 cursor 分层。UI 无权直接执行效果/授予权限；日志与终端/协议分别走独立通道。
多客户端读投影，修改操作验控制权限；断线/detach 不隐式 cancel，stop Host/Box 是独立命令。
首版只承诺同 epoch/保留窗口内的内存查询；重启/过期明确 ResumeUnavailable，不承诺磁盘恢复。
C1 的 A/B fixture 选择使用 epoch 与选择修订作准入。开会话时冻结引擎及修订。按旧 scope 查询、审批、取回执
仍对应原引擎。会话各自保留内存事件与游标，不接受其他会话的 operation、approval 或 artifact IDs。

AC-019（C1 本地确定性范围已验）：T01–T08，经实际 Bun/OpenTUI 前端 + Rust 产物 + 本地传输，覆盖 headless 同义结果、
allow/deny、并发工具、重复/冲突 key、审批过期/越权、忙时取消、断线按原操作查询、epoch/gap、队列限额、
终端注入与 PTY 清理。细分证据见 [C1 验证记录](validation.md#2026-11-28-g1-独立验收)。记录版本/摘要/OS，不用前端 mock 或截图替代后端效果证据。

## BC-013：未来规范会话接口 ↔ 原生/外部 Harness adapter（DESIGN_PENDING）

普通 UI 会话、Box 生命周期、MCP Tool 与 ACP/原生协议分别协商。外部 harness 拥有自己的 loop、provider、
MCP 与压缩；原生 genai/models.dev/rmcp 不自动注入外部。规范与原生 ID/配置/状态映射可追溯，
capability unavailable/Unknown 显式返回；没有可靠事件时不能从文本制造 receipt 或审批已拦截的保证。
真实效果控制只能承诺已验证的 mediation/执行后端约束；需要而不支持的权限/审批能力必须拒绝。

C2 的确定性 Host 已分别投影单选 Question 与 Permission。`answer_question` 绑定 scope、operation、question、
intent revision 和 choice；回答完成后仍需独立审批才可产生效果。同答返回首次回执且不发新事件，Stop 拒绝后续回答。
回执、终态与事件仍以原会话为范围。参与者的产品 ACL、外部 harness 的提问映射及持久恢复按后续合同验收。

离线引擎命令沿用 Host 的 loopback、独立 bearer 和 epoch 校验。可信启动方固定适配器、运行时及 VM 资产。
调用方提交引擎和 request key，按同一 key 查询原尝试或请求停止。重放同一绑定只读取原记录，跨引擎重用 key 返回冲突。
启动、会话准入、驻留状态和取消结算分别记录。结束的准备探针返回 `session_observed_closed`；只有实际连接仍在、
且适配器进程经该隔离实例观察到时，才返回驻留会话。鉴权需求按 `auth_required` 返回。旧 epoch 拒绝恢复；未能确认清理或准入结果时保留未决。
离线路径只允许 ACP `initialize` 和 `session/new`，以及 Host 自己的状态检查与关闭。模型、登录、工具执行和会话恢复有各自的准入条件。

AC-020（Host 离线子集已验）：至少一个真实固定版本 ACP 或 Codex app-server producer/adapter/consumer 配对，
验证握手、输入/流终态、并发工具链、审批 allow/deny/stale、取消与完成竞态、错误/usage 来源、
断线查询/恢复能力边界；无该能力时明确 unavailable。自写协议 fixture 不算真实 harness 兼容。

## BC-014：未来 BoxTemplate ↔ 实例装配/运行环境（DESIGN_PENDING）

语义对象见 [平台架构](platform-architecture.md)。模板有格式版本/不可变 digest、harness/adapter、
目标平台、语言依赖、MCP/Skills 来源/哈希、策略、SecretRef 与 storage binding；本轮未发布 manifest schema。
实例持有有效 revision/generation/进程 owner，安装步骤按执行内容授权。密钥只在运行时按范围解析注入，
不得烘焙进模板/镜像/导出/日志。外部 Skills 格式与 MCP 能力须逐项验证，不宣称跨 harness 通用。

AC-021（NOT_RUN）：固定实际 harness + 语言运行时 + MCP/Skill 的环境配对；验证缺依赖、平台/版本不兼容、
来源变更/损坏、配置升级、凭据范围/撤销/脱敏、启动失败、停止/清理、临时环境销毁后证据保留。
实例 Ready 不等于任务成功，重启 generation 不复用旧审批；不修改现有 Python/PuPu 生产环境。

## BC-015：未来隔离要求 ↔ 实际执行后端（DESIGN_PENDING）

requested/effective guarantees 分别保存；具体容器/VM 等后端未选型。host-process/venv 明确无 OS 隔离。
只允许已验证的资源、路径、网络、进程约束，需求无法满足则拒绝，禁止无声降级。应用层权限与 OS 隔离
分别验证；外部 harness 能否拦截工具调用不能从“装进 Box”推断。Rust 内存安全不是此边界的证明。

当前离线 Box 验收以固定 vfkit 和来宾资产为基线。准入逐个检查网络、凭据、宿主挂载、可写状态、输入只读及资源要求。
来宾的运行数据按实例分开，合成输入可用同一只读块。隔离结论取自真实重叠运行的来宾观测、宿主摘要与进程回收，
按实际验证的设备、进程和资源范围报告。驻留引擎只允许该实例的私有控制通道，诊断通道单独保留。

AC-022（本地固定 VM 子集已验）：实际 backend/OS/arch/产物组合验证声明的文件/挂载、网络、进程树、资源与凭据限制，
含失败启动、取消、强杀、超时和清理后残留。报告未覆盖机制；未经过这些验证不能启用相应隔离承诺。

AC-023（C1 子集已验，BC-010/012/013）：同一长输出/慢 UI 情况下控制命令仍可达，snapshot/cursor 补齐不丢
关键事实；超保留窗口/host 重启显式失败，Unknown 不盲重发；原始工具/evidence 与规范投影可对应，
终端清洗/截断不改原文。外部不提供信息时 Unknown/unavailable，不伪造零 usage 或统一终态。

## BC-016 引擎包发布与加载

状态 `DESIGN_PENDING`。Producer 是 OpenBox 的候选构建和验证任务及独立发布签名流程。发布端将实际产物、
验证报告和授权范围规范化为不可变的引擎组合及资格记录，再发布带签名的目标元数据与包。HTTPS 交付的
元数据由严格 updater 校验，并在本地不可变缓存中安装。Host 消费已激活资格及确切 `bundleId`，以实际
启动路径、可执行摘要与握手结果确认加载身份。详见[实施计划](engineering-milestones.md#引擎包自动验证灰度与回退)。

准入 `VERSIONED`。记录 schema、engine/channel、OS/arch/ABI、Host 合同版本、ACP 协商能力、认证方式、
权限 profile、可写状态读写版本、组件摘要与长度、来源和证据。未知必需字段、关键版本不支持、身份或摘要
不匹配、签名过期/重放、资格不齐或摘要撤回时拒绝激活并给出原因。仅按协商保留可选扩展。一次操作持久
绑定 `bundleId`、配置/权限修订及实际进程身份。发行资格与用户运行时授予的权限分别验证。

- **AC-024（NOT_RUN）**：真实指定平台发布候选 → 严格 updater/实际 Host。验证有真实可执行组合的干净安装、
  启动身份、握手、有效权限及失败清理。分别验证批准、拒绝、提问、MCP、取消和未决分支。确定性夹具与获授权
  的代表性模型/工具闭环分别记录。覆盖错误 CLI 路径、缺资产或错误 digest、能力不符，以及把 API Key 证据
  用于订阅时拒绝晋级。用户最终使用的实际 Host 与适配器/CLI 按精确配对留证。
- **AC-025（NOT_RUN）**：真实签名索引和发行包 → 目标机器的严格 updater/实际 Host。验证正确分批启用、
  下载/解包/指针提交失败或断电重启、并行安装、过期或跨通道元数据、旧元数据重放、撤回和密钥轮换。验证更高
  元数据序号切回仍合格的旧包，活动会话及旧状态可读，新候选不覆盖用户目录、账号存储与 journal。验证无外部
  效果的初始化才可有界回退，以及派发后失联只查原 operation 或保留 Unknown。

## BC-017 Agent Builder 调用 Box

状态 `DESIGN_PENDING`。Builder 产生已发布 Box 定义及逻辑凭据引用，Workflow 准入将可达依赖规范化为不可变
执行快照，调用 adapter 经版本化 Host 命令/事件接口收发类型化数据。Host 负责 Box 可调用生命周期、原交互
请求、权威状态和结果。Builder 与独立消费者校验投影。组件依据 [CP6](engineering-milestones.md#agent-builder-接入)
复用 BC-012/013/014/015 及 SEQ-006/010–012 的能力和生命周期语义。

准入 `VERSIONED`。调用绑定父 Workflow run、node、attempt、request ID、Box revision/digest、目标平台、
实际 `bundleId` 与 Host 合同。输入输出使用已发布 schema。事件带游标和可查运行身份，产物带摘要及可读
作用域。不同输入复用 request ID 明确冲突，未知必需 schema/能力、身份错配、撤回、权限缺失或输入不合法时
拒绝执行。已支持扩展按版本协商。Query 与 Respond 检查调用方权限。`Question` 与 `Permission` 分别投影并
绑定 actor、interaction、attempt、策略修订及到期信息。`ResumeUnavailable` 与 `Unknown` 按可观察事实返回，
结果未确认时保留原操作与证据，暂停下游。

- **AC-026（NOT_RUN）**：实际 PuPu Builder 产物 → 实际 Host/Box 组合；经同一公开接口验证预检、重复及冲突
  request ID、两类交互与晚到/越权应答、审批拒绝、detach、Stop 和清理、事件断档、冷重连或准确拒绝恢复。
  A/B 切换覆盖尚未走到的 Box 节点，重复查询可读原 attempt。撤回或权限缺失阻止恢复。失联且效果未决时
  保存 Unknown，拒绝下游和重派。
- **AC-027（NOT_RUN）**：Builder 导出 → 独立严格消费者和实际 Host，在 PuPu 关闭的干净目标环境验证同一
  Box 修订、对应平台组合、逻辑凭据重绑、权限、结果和产物。导出物排除密钥、认证缓存、本机绝对路径及在途
  运行身份。覆盖缺组合、错摘要、错版本/必需能力、无授权和有效旧修订回退。更新另发修订，回退验证既有状态
  与产物未被覆盖。每个声明支持的引擎及平台分别留证。

## BC-018 PuPu 聊天历史与 Unchain 持久层

PuPu 是聊天记录的所有者。PuPu 聊天入口与 OpenBox 分别产生用户输入及运行事件，经 PuPu 侧的版本化编排写入 Unchain 的实际持久层。原始记录含聊天、引擎/原生会话绑定、运行和事件身份、顺序、消息内容、工具交互及已知终态。用户可见投影从已提交记录恢复。CLI 内部状态独立保存，模型摘要和上下文裁剪不会改写聊天原文。

准入 `VERSIONED`。写入验 schema、聊天归属、已有绑定及事件身份，序号连续、同键同内容幂等，同键异内容冲突。外部未知事件按协商范围记录，无法投影的必要事件显式失败。未确认持久写入按同键查询或重试写入，不能重派原工具。记录横跨的 PuPu、Unchain、OpenBox 产物及实际加载 manifest 作为证据。

- **AC-028（PARTIAL）**：实际 PuPu sidecar 导入选定 Unchain，保存并读取两轮完整历史、工具和审批记录。验证重复、身份错配、未知字段和写入冲突。冷重启后保持内容、顺序和绑定，独立核对可读记录与实际 manifest。开发验证已覆盖两轮与重启留存，完整原生绑定准入和正式产物验收待做。

## BC-019 PuPu 宿主桥接与 OpenBox 聊天运行

PuPu renderer 经 preload / main 调用 OpenBox，由 OpenBox 投影实际 CLI 事件。协议 `VERSIONED`，以 `chatId` 绑定 Host/引擎 bundle、原生会话和工作区状态，以 operation、interaction 和工具调用 ID 关联响应，必要能力或身份不匹配时拒绝。批准只结算当前等待项。重开 UI 从已确认历史读起，待决状态向原 Host 查询，冷恢复只用原生支持的会话能力，未知效果不重派。首个离线入口明确限定在隔离开发配置，错误关闭且无正式模型回退。

- **AC-029（PARTIAL）**：实际 PuPu 与实际 OpenBox 对接，在原聊天 UI 验证审批、结果、拒绝、重开和第二轮续聊。用原生会话 ID 与 Host 回执证明续用，检查陈旧交互、错会话、协议不匹配及断线未决。限定桌面场景已通过，包含 AC-032 的冷恢复。完整错窗口和生产 Host 集成另验。
- **AC-031（NOT_RUN）**：分别以第二个实际 CLI 和跨引擎切换验证历史完整、目标上下文范围和重新授权。按部署产物与提供商资格分别留证。

## BC-020 外部 CLI、审批与 OpenBox 工具接口

OpenBox 为已准入 CLI 会话配置明确工具集。CLI 发出闭合参数调用，Host 或受控工具服务校验调用身份、允许的工具与参数、运行和审批决定，再经实际 MCP 调用现有只读 Callable。结构化结果按原调用 ID 返回，记录授权和结果；无授权、待审批、错误版本、参数或工具不匹配不执行。仅支持经过验证的能力。首条离线验证由 Codex App Server dynamic tool 提出调用，由 OpenBox 做审批并调用 MCP；产品 ACP 能力另验。离线 fixture 只供应模型侧的确定性输入，使用无凭据环境和受限本地传输，工具执行及审批仍走实际边界。

- **AC-030（PARTIAL）**：实际 CLI 及选定适配器从确定性本地输入触发真实 MCP，读回真实工具结果。允许前零调用、允许后一次、拒绝及迟到决定零调用。验证补偿查询不会重复调用，并核对模型流量目的地和实际产物。原生及固定 ACP 组合的离线交互在 AC-033 验证。完整生命周期与产品 Host 仍待验收。

## BC-021 Host 冷恢复与原生会话绑定

离线 Host 将 `chatId`、引擎、原生 session ID、工作区、operation 和工具回执保存到实验专用私有状态。准入 `VERSIONED`，状态写入经过独占锁、临时文件及原子替换。重启从旧绑定加载原生状态。原生 Codex 走 `thread/resume`，ACP 适配器在协商支持后走 `session/load`。恢复期间的历史重放只用于确认原生状态。PuPu 时间线来自 Unchain journal，按原事件键保留完整历史。

重启重新生成 Transport 授权，确认已结算操作可回读，未结算操作记录 `Unknown`。旧审批不能跨启动结算。缺失或失效的原生状态明确失败，不能以新 session 替代。新运行使用新 attempt，审批绑定 session、run 与 tool call。原生模式以返回值和实际 CLI 记录核对，Codex 用只读及人工审批，Claude 使用 `default`。

- **AC-032（离线 VERIFIED）**：实际 PuPu、sidecar、Host 和原生 CLI 全部退出，重开同一 chat 后确认旧记录一致、新 attempt 使用原 native ID。独立验证损坏 transcript、断在审批、旧授权及同运行不重复派发。
- **AC-033（离线 VERIFIED）**：两套锁定 ACP 真实进程分别经 PuPu 允许 → 真 MCP 回执 → 全进程退出 → 恢复原会话 → 发起新审批并拒绝。核对运行身份、实际模式、单个真实回执与拒绝记录，并保留默认自动审批拒绝的区别证据。

## BC-022 Rust Host 与真实 ACP 适配器

PuPu 宿主桥经鉴权的 `/v1/offline/{start,poll,respond}` 连接正式 Rust Host。HTTP v1 准入 `CLOSED`，只接受声明字段、原聊天、运行和审批键。Rust Host 负责准入、持久绑定、ACP v1 stdio、监督进程、一次性审批及 MCP 回执的归属。ACP 边界 `VERSIONED`，核对实际启动资产及版本后协商能力。适配器更新映射为 Host 状态，用户决定只提交到该原始 ACP 请求与实际 `optionId`。未知必要能力、错误绑定、无会话恢复支持、未决操作均显式失败或 `Unknown`，不新建替代会话，不重做工具。模型端口只能指向本机的隔离 fixture。测试数据与 Rust Host 状态分开。

- **AC-034（离线 VERIFIED）**：真实 Rust Host → 固定 Codex ACP/CLI → 真 MCP。从实际 PuPu 允许一次、核对回执、关闭全部运行进程、用同一 chat 续原语义会话、再拒绝。Sol 核对两轮的 `read-only` / `on-request` 和实际回执。
- **AC-035（离线 VERIFIED）**：使用实际 Claude ACP/CLI 做同样的实际 PuPu 往返。Sol 核对两轮 `default` 模式、重启后的原生会话与真实回执。
- **AC-036（离线 VERIFIED）**：实际 Rust route 负例包含非离线启动、错误授权、未知字段、重复/冲突运行、错聊天和旧审批。独立核对实际 Rust 二进制、ACP 产物与 Unchain wheel/manifest。未结算重启验证 `Unknown`、不接受旧审批及不自动派发。

## BC-023 PuPu 本地安装候选与内置 OpenBox 运行时

PuPu 本地打包器产出 macOS arm64 DMG。安装后的 Electron 主进程消费应用资源目录中 `CLOSED` 的离线验收清单，按固定相对路径读取 Rust Host、Node、两套 ACP 与 CLI 和只读工具试件。记录平台、清单版本、各资产 SHA-256 及 DMG 摘要。仅显式启用的离线候选可建立 Host 连接。缺清单、错版本、缺资产、摘要不同或端口无效时关闭入口。打包路径只接受包内进程及本机模型端口。主进程消费 Host 的回环 bootstrap，Sidecar 消费 frozen archive 内同一个 retained Unchain wheel 的内容。核对实际进程导出的 manifest、模块来处及 wheel 字节。MCP 使用同目录的四个工具模块和包内标准 MCP Python，文件缺失时报错。模型服务由独立的回环测试进程供应，ACP、工具、审批、历史和原生会话恢复走实际程序。

- **AC-037（本地安装版 VERIFIED）**：从只读挂载的 DMG 复制应用到空目录，卸载镜像后以干净 profile 和环境启动。核对实际加载的 Host、ACP、CLI、MCP 与 frozen sidecar 的路径、摘要和 manifest。安装候选以默认配置或非法模型端口启动时，离线入口关闭。另从已安装 ASAR 提取同一准入模块，验证错误资产和清单的拒绝行为。
- **AC-038（本地安装版 VERIFIED）**：安装版 Codex 从聊天内批准一次并产生真实 SHA-256 回执。退出 PuPu、sidecar、Host、ACP 与 CLI。重开原聊天，完整恢复首轮记录，第二轮沿原生会话新增审批并拒绝，核对无新工具回执。
- **AC-039（本地安装版 VERIFIED）**：在单独干净 profile 对安装版 Claude 做同样的往返。两套安装版测试分别核对新旧 PID、运行和审批标识、Unchain 事件摘要及仅回环模型流量。

## BC-024 PuPu CLI Provider

**计划状态 `PARTIAL_VERIFIED`。** 本机打包验收版已接入固定引擎下载、独立缓存和普通聊天。完整产品能力仍按以下合同验收。OpenBox Host 从固定引擎包和实际 ACP 会话生成版本化能力描述。Electron main 向 renderer 投影内置 Provider、引擎 ID、账号与安装状态、已验证的模型和模式 ID 及动作能力。PuPu 的设置、模型下拉、状态和报错统一使用「Claude Code CLI」和「Codex」。OpenBox 是内部运行时，产品界面以用户所选引擎为准。能力读取得到显式未就绪状态时，设置和模型下拉可显示原因。Renderer 选择经 preload/main 提交封闭的聊天执行描述，字段包括执行类型、Provider ID、引擎 ID 和可选模型或模式 ID。Host 解析服务端受信的逻辑账号、引擎包摘要、工作区与权限修订。Renderer 提交的任意可执行路径、模型端点、凭据或自报能力均拒绝。生产连接和离线试件分别准入。

聊天执行类型及绑定由 PuPu 持久保存。首次派发前提交用户原文并冻结 `chatId`、引擎、逻辑账号、固定引擎包和工作区。Host 以 operation ID 接纳运行，分配原生 session 后写入同一绑定。严格核对端到端协议版本、发送窗口、chat、session、operation、interaction、工具调用及权限修订。未知必要能力、失效账号、引擎包不可用或无权限在派发前拒绝，原历史仍可读。无法确认结果的操作保留 `Unknown`，查询原 operation。模型或工具的未知效果禁止重发，也禁止回退到其他引擎或计费方式。Question 和 Permission 使用不同响应合同。审批分别记录提交、Host 接纳及工具效果，Stop 关闭后续派发并按实际可观察状态结算。

- **AC-040（本机普通聊天已部分验证）**：实际 PuPu 普通聊天的设置、模型下拉、选择持久化及双 ACP 离线派发。界面两项及其状态、错误文案使用「Claude Code CLI」和「Codex」。验证同窗口的常规模型聊天、错误/陈旧模型 ID、错窗口、错聊天、未就绪引擎、首轮和同聊天第二轮、两次连续交互、拒绝和停止。关闭 Provider 或一个引擎后，已保存聊天可读。
  在 Models 分别从空缓存点击下载，验证安装中、失败重试、成功状态及关闭重开。精确安装包应落在 PuPu 私有目录，终端 CLI 与其配置独立。此入口只执行包安装，不创建原生会话、不登录、不派发模型。
- **AC-041（正式候选 NOT_RUN）**：实际发布候选装到干净目标，无开发工具，检查正常启动、冻结 sidecar 导入及同一 retained Unchain wheel/实际 manifest、Rust Host、引擎包摘要、真实隔离和工具路径。签名、深层校验与所需公证证据单独记录。[CP2.5b QA 记录](validation.md#2026-11-29-cp25b-同一-qa-dmg-的干净-macos-复测)包含干净 macOS 安装消费、真实 ACP、按需下载和离线工具的证据。
- **AC-042（双原生会话冷续聊已验证）**：分别复验两套引擎的完整退出/冷恢复、取消和断开、旧审批和未知效果。实际原生状态中核对同一 session、工具回执次数、已提交历史和运行终态。
- **AC-043（NOT_RUN）**：获授权后，对每个要开放的认证范围和组合验证账号连接、通过用户选定方式计费、小额模型与真实工具往返、认证失效及回退。参照 BC-016。资格未通过的引擎保持关闭。
- **AC-044（NOT_RUN）**：后续验证同一 PuPu 聊天的显式跨引擎转接。核对目标收到的上下文、历史保持、旧权限不继承以及失败可恢复。

## 状态序列

- **SEQ-001 / M0 / AC-001–003、008：** Ready → Running → AwaitingApproval → allow →
  模拟回执 → Completed；或 deny → Denied，模拟写为零。重复 step / 迟到 approve 不改变终态。
  reset 是创建全新实验场景，不是 durable resume。
- **SEQ-002 / 将来 / AC-005–006：** 发出 effect → 外部可能执行 → receipt → 持久提交 →
  restart/replay。不确定发送结果保留 UNKNOWN，必须查询或人工/adapter 特定协调，不能盲重发。
- **SEQ-003 / 将来 / AC-007、014：** 验来源 → Inbox 唯一键+Pending → 源 ACK 连续前缀 →
  决策+可恢复动作 → 忽略/延后落账，或按 activation/input ID 交付 Invocation/Run →
  Invocation 耐久接纳或 Run checkpoint 确认 consumed → 执行/投递分别结算。
  中途崩溃、重派、撤销和无可重放游标来源分别验证，不混成一次游标提交。
- **SEQ-004 / 将来 / AC-009：** Agent Tool 调用或运行阶段通知 → 受限 snapshot/参数 →
  纯 value/delta/效果提案 → 合法性与权限检查 → 必要的审批/留账 → 才执行 IO → 关联回执；
  IO 型 handler 在 driver 中调用，不能在提案阶段先执行。Agent.as_tool 再进入子运行序列。
- **SEQ-005 / 将来 / AC-011、015：** 普通调用 → Invocation → 最终 intent 校验/审批 →
  按 profile 留账 → supervised dispatch（纯结果可跳过外部 IO）→ receipt → 结算原 call ID；不创建 Agent Run。
- **SEQ-006 / 将来 / AC-012：** 父 Invocation/delegation+WaitSet → 独立 child → 父 Waiting/yield slot →
  状态+cursor 等待 → child receipt → 原父调用一次结算；取消和重复恢复有独立负例。
- **SEQ-007 / 将来 / AC-010：** 固定 revision/范围 → 编译预算 → Trim 或 Summary effect →
  候选产物 → generation/config/revision/CAS 复核 → 原子安装 view+cursor+baseline；失败保留原有效状态。
- **SEQ-008 / 将来 / AC-011、013：** phase snapshot → Observer proposal → gate → reducer/效果；
  已提交事实 → 只读投影 → TUI/telemetry。用户操作另经命令准入，不从观察流回写。
- **SEQ-009 / 将来 / AC-017、018、005：** 固定目录快照 → 按 host/config 解析并验 adapter 支持 →
  编译预算/冻结模型 intent → genai → 工具提案 → 核心校验/冻结 intent 并按 profile 留账 → 审批与派发前复验 → 本地或 rmcp driver →
  关联 receipt/结算 → 下一轮模型 view。普通 MCP Invoke 从准入进入 SEQ-005，不额外调用 genai。

- **SEQ-010 / 将来 / AC-019、023：** 协商/授权 → 开 session → 按 key 接纳 operation → snapshot/cursor +
  增量投影 → 操作指定审批或 cancel → receipt/typed outcome；断线后同 epoch 查询原操作并补状态，
  不因响应丢失重做。epoch/保留失效明确 ResumeUnavailable，外部效果未决保持 Unknown。
  C1 已验证选择 A → 会话 A 等审批 → 按当前 revision 选择 B → 新会话用 B → 原会话完成 A。
  A/B 事件游标和证据各自保留，过期选择和跨会话审批遭拒绝。
- **SEQ-011 / 将来 / AC-020：** 固定 harness/adapter/协议 → 协商有效能力 → 规范输入映射原生身份 →
  原生事件/交互 → adapter 验证并关联投影 → 原生完成/错误/未决结果；无工具审批/恢复能力不伪装支持。
- **SEQ-012 / 将来 / AC-021、022：** 固定 BoxTemplate → 校验产物/环境/权限 → 核 requested/effective 隔离 →
  装配实例并按范围注入凭据 → 启动/握手 → Ready → 操作 → 显式 stop/监督清理 → 结算或标记未决 →
  按保留策略移交证据；缺必要保证即拒绝，不偷偷 host-process 降级。
- **SEQ-013 / BC-016 / AC-024、025（NOT_RUN）**：以 `engine + platform + channel + 资格范围` 选择组合，
  以 `bundleId` 标识不可变实际产物。上游发布 → 候选 → 精确验证 → 签名灰度 → 稳定选择指针 → 新 session
  冻结组合。缓存、可信元数据、选择指针和会话绑定有各自持久记录。并发或重复下载安装不改变旧选择，失败和
  重启从最后已验证指针恢复。回退用更高元数据序号重新选择仍合格组合，已有运行查原身份。撤回阻止新启动或
  恢复。派发后未知结果按 SEQ-002 对账。
- **SEQ-014 / BC-017 / AC-026、027（NOT_RUN）**：以父 run/node/attempt/request ID 与 Box revision 标识。
  根运行接纳并持久保存依赖快照 → Invoke 关联 child → typed interaction 等待或继续 → Stop/对账或结算结果。
  journal 记录 request、绑定、interaction、游标、决定与回执。断线重连查询原操作，冷重启仅按已验恢复能力
  继续且复验当前授权。重复/晚到应答不重复派发。新修订或显式回退只在新准入选择，当次未决效果保留原证据。
- **SEQ-015 / BC-018、019 / AC-028、029、031（PARTIAL）**：创建 PuPu chat 并保存用户原文 → 固定新原生绑定 → 关联并逐步提交运行事件 → 读取原始时间线 → 关闭并重开 PuPu，查原操作及原生会话 → 同引擎在原绑定上发送新输入。重复写入只查回同一事件，未决操作保留状态。切换引擎将选定交接内容送入新绑定。
- **SEQ-016 / BC-019、020 / AC-029、030（PARTIAL）**：固定会话工具集 → 实际 CLI 提出工具调用 → 展示与调用关联的审批 → 允许一次或拒绝 → 唯一工具回执或明确拒绝 → 历史提交及展示。过期、重复或错身份的决定不得新增派发。断线与重启以已提交结果查回，未决执行不自动重做。
- **SEQ-017 / BC-021 / AC-032、033（离线 VERIFIED）**：持久保存已完成操作与原生绑定 → 所有运行进程退出 → 同一状态目录启动新 Host、adapter 与 CLI → 校验绑定和原生状态，加载会话并重新协商模式 → 新 attempt 在同一原生 ID 续聊。重启前未结算的操作进入 `Unknown`，已完成记录保持精确一致。
- **SEQ-018 / BC-022 / AC-034–036（离线 VERIFIED）**：PuPu 持久保存原文 → Rust Host 接纳 run 并绑定实际 ACP session → 记录关联 tool call 与一次性审批 → 派发后只认对应回执 → Rust 和 Unchain 各自保存实际事实 → 冷启动校验原状态，ACP `session/load` 后新 run。相同 run 只回读，冲突拒绝。新进程的 token 与旧审批隔离，未决留账。
- **SEQ-019 / BC-023 / AC-037–039（本地安装版 VERIFIED）**：固定 DMG 摘要 → 安装到空目录 → 新 profile 启动 → 同一 `chatId` 的首个 attempt 待审批、批准、提交单份回执及历史 → 所有运行进程退出 → 使用同一安装与 profile 恢复 journal、Host 和 native session → 新 attempt 待审批并拒绝。核对旧事件无改写、没有重复效果。缺资产或身份不符时保留原状态并停止，清洁重试使用新 profile。
- **SEQ-020 / BC-024 / AC-040–044（本机离线切片已部分验证）**：设置获取能力 → 选择引擎 → 保存聊天执行类型、冻结初始绑定及首条输入 → Host 接纳 operation 并补齐原生会话 ID → Unchain 追加用户可见事实 → 结束或 Stop → 冷恢复原会话、新 operation 续聊。提交故障通过原键查询。重复键核对输入，冲突明确拒绝。连接失效或回退保持已有历史和绑定。后续显式转接以原聊天身份及新绑定修订创建不同原生会话，失败时保持原有效绑定。
  Models 的下载入口复用同一受限安装 IPC。以引擎和 PuPu 资料目录为键，从未安装 → 下载并校验 → 原子发布 → 已安装。失败后可重试，同引擎重复下载归并，重开以实际校验结果显示状态。此序列在聊天派发前独立完成。

M0 的磁盘重启/远程部署为 N/A（实验状态按定义只在内存）；未来生产恢复、跨语言桥接、
原生 provider、PuPu 正常/graph/subagent 与打包产物测试全部是 NOT_RUN，不属于 N/A。

### 本地官方 CLI 预览（历史阶段）

本阶段的终端聊天入口已由 BC-026 的 PuPu 普通聊天入口接替。原生流程仍负责用户主动登录。

- **BC-025**：本地预览由明确的启动参数和独立 PuPu 资料目录启用。Models 的下载和卸载复用受限 IPC。登录与打开 CLI 仅从固定引擎缓存启动原生程序，凭据由官方 CLI 写入私有环境，PuPu 不接收凭据。`--official-acp` 校验固定产物后只允许初始化、认证状态和已认证后的模型元数据读取。Codex 使用 `session/options`，Claude 的元数据会话禁用工具和 MCP。反向请求取消。输出的封闭字段为 `auth`、`model_options`、`current_model`、`metadata_status`。
- **SEQ-021**：校验本机缓存 → 用户主动打开原生登录并完成 → 重新查询认证和实际模型选项 → 用户选择原生模型并打开 CLI。未登录或无法获取目录时不编造模型选项。终端持有缓存租约；关闭后可卸载对应版本，保留其他引擎、认证状态和聊天。普通聊天的离线链路与该启动方式分开。
- **AC-045**：本地预览验实际产物、两个登录入口、独立目录、未登录模型目录门控及单引擎卸载。已登录的模型读回、官方服务首轮须由用户亲自验收。PuPu 聊天内的官方模型派发和工具权限另验。

### 正式 CLI 的普通聊天预览

- **BC-026**：PuPu 聊天选择已安装且已认证的引擎与实际模型选项。受限 IPC 将聊天、操作键、文本和可选模型 ID 交给官方 ACP Host。Host 使用与原生登录相同的私有凭据环境，独立保存会话与运行状态，通过 ACP 回读已接受模型。第一版限定文本交互，CLI 权限和工作区配置独立于离线试件；能力不足在派发前拒绝。原文和已结算的回复仍由 Unchain 保存。没有显式选型时沿用原生会话当前模型，新会话采用其原生默认模型。
- **SEQ-022**：选引擎 → 读取真实认证与模型选项 → 用户选择模型并发送 → 验模型与有效权限 → 关联原生会话并只派发一次 → 记录返回文本或未决状态。未认证及陈旧模型在发送前拒绝。相同操作键验证聊天、文本、模型一致；失联保留原操作，重启从该引擎的私有会话恢复。
- **AC-046**：测试正式入口与离线入口隔离、未登录不派发、模型回读与错误、取消反向请求、操作键、重启和实际包来源。自动化用确定性 ACP 替身验证 dispatch，实际固定二进制在新资料目录验证登录前门控。用户亲自在 PuPu 内登录并发送两套官方服务的首条消息后，记录真实往返结果。

### 普通聊天的工具与 Skill

- **BC-027 工具执行端批准**：先在显式启动的离线 Host 中验证一个固定版本的 SHA-256 Callable。MCP 使用独立 loopback 入口与当前会话范围的秘密，Host 控制接口保留自己的鉴权。模型只提供封闭的参数对象 `{input_base64}`。Host 校验 Base64、尺寸和静态工具 ID，并生成调用与批准身份。待决记录绑定参数、会话、运行及本次 Host 生命周期。调用者不能提供绝对路径、外部 URL、批准或回执。已批准的调用只从 Host 执行端返回有绑定的真实结果。离线实现的会话与授权不跨 Host 重启有效。恢复、外部副作用和持久结果依照实际能力另验。
- **SEQ-023 / BC-027**：Host 发放限定会话的访问能力 → MCP 初始化和发现 → 验参数并登记 pending → 有权限的调用者提交匹配的一次性决定 → Host 消费批准后计算并保留可信结果，或拒绝并无效果。对陌生会话、取消、过期、重复以及掉线后迟到批准的处理以验收记录为准。挂接 PuPu 时，审批、决定和回执沿用其独立 Unchain journal。新会话使用新能力，旧操作不得自动重放。
- **AC-047 工具执行端和聊天集成**：第一步以真实离线 Host 的 MCP 入口验证初始化、发现、严格参数、独立凭据、等待批准、拒绝零执行、允许一次、重复、超时和清理。第二步用对应锁定的 Codex/Claude CLI、ACP 和 PuPu 对上同一批准 ID；验两轮、同一轮的后续调用、重开、回执与包身份。既往 ACP stdio 试件与新 Host MCP 路线分别留证。正式已登录服务的两套往返由用户另验。
- **BC-028 只读 Skill**：PuPu 的发行切片先从 Unchain 的已安装纯指令 Skill pack 按 `{source,source_id,name}` 解析一个用户明确启用的 Skill。将 inventory revision、精确身份、正文 revision 和摘要冻结到当前 operation，严格核对可调用性及大小；读取入口不接受路径、任意正文或脚本。向 ACP 投影时明确正文来源，保持用户原始消息与 Skill 版本记录可区分。Skill 所声明的工具只是能力需求，交给工具授权重新核对。工作区目录、用户目录、toolkit 内嵌脚本和任意文件访问各自需要验收。
- **SEQ-024 / AC-048 / BC-028**：选择已装版本 → Unchain 重验并读取确切正文 → 对该 operation 固定摘要 → 提供给真实 ACP 会话 → 记录所用版本。旧版本、不可调用、错误来源、路径绕过和未经批准的工具尝试均作为负例。两套 CLI 对同一受测版本的使用用确定性的本地模型试件验证。重开对账通过已有版本引用，缺内容或身份失效时显式阻止新派发。Builder 延后复用固定能力和交互合同。

- **BC-029 / SEQ-025 / AC-049 聊天工具验收**：打包 PuPu 在独立离线资料目录通过现有 preload 读取 Host 管理的唯一工具选项。第一个 operation 以可选的 `tool_id: "sha256_bytes"` 将该选项冻结到 PuPu 聊天和原生 ACP session；省略关闭能力，后续变更须新建聊天。Host 仅给已选会话注入限定的回环 MCP，按每个 operation 生成独立批准身份。PuPu 使用原确认组件回复 Allow 或 Deny。Host 执行端将真实回执与批准关联，Unchain 先写入已观察到的原文、审批和结果，聊天按这些事件展示。离线和官方启用条件互斥，权限不匹配在派发前拒绝，旧交互及回执不能替代当前决定。同一会话中两套固定 CLI 各验首次与后续消息、允许和拒绝、精确回执、切换工具被拒绝，并按实际包记录 UI、Host、回环模型和 sidecar 来源。另验新聊天不选工具时的无工具路径以及关闭状态。跨进程重启可回读已写入事实，未结算状态不得自动重跑。

- **BC-030 / SEQ-026 / AC-050 普通聊天的只读 Skill**：离线资料目录显式启用后，普通聊天可选一个 Unchain 已安装并允许用户调用的纯指令 Skill。渲染端只提交身份、目录版本和正文版本。主进程在派发前向已认证的 Unchain sidecar 读取同一快照并校验 SHA-256，Rust Host 复核后将正文作为独立 ACP 文本块传给所选 CLI。用户原文单独存入 Unchain，随消息记录 Skill 身份和版本。缺失、陈旧、权限不符或超出约定大小的 Skill 在派发前失败。选 Skill 不启用任何工具，工具仍按当前聊天的独立策略和批准执行。验收用同一签名包的 PuPu、实际 sidecar 消费者、固定 CLI 和回环试件，检查选取、清除、两套 CLI 对正文的区分、版本和工具权限边界，并记录独立测试覆盖的错误路径。

- **BC-031 官方聊天的工具与只读 Skill**：签名 PuPu 测试包的专用 `official-profile` 以显式启动参数启用能力。普通聊天沿用既有 IPC，经主进程向固定 Rust Host 发送聊天、运行、原文、可选原生模型 ID、固定工具 ID `sha256_bytes` 和经 Unchain 重读验证的可选 Skill 快照。渲染端只能发送 Skill 身份、目录与正文版本。Host 控制请求、工具参数、批准和回执保持 CLOSED；未知工具或字段、错位或迟到的批准拒绝。只读 Skill 单独作为当前 ACP prompt 的上下文，用户确认的发送操作会将其交给该 CLI 和官方服务。Unchain 历史记录原文、Skill 版本、批准和回执。独立 Host MCP 只暴露无副作用的 SHA-256，且任何执行都需要当前运行的一次性批准。旧的官方文本入口和离线验收启用条件保持独立。
- **SEQ-027 / BC-031**：验证包、独立资料和固定引擎 → 用户签入 → CLI 认证和模型回读 → 绑定聊天工具范围和原生会话 → 核对本轮 Skill → 派发 → 记录原生工具申请和 Host 批准 → 允许一次返回同一调用的回执，或拒绝无执行 → 写入 Unchain。当前官方预览的工具聊天只允许一次运行，避免在原生适配器未证明能逐轮重绑 MCP 时复用旧租约。需要另一次工具测试时新建聊天。未结算运行重启后保留原身份对账，禁止自动重发。未明确启用工具的聊天不注入 Host MCP，文本和只读 Skill 可沿已有原生会话继续。
- **AC-051 / BC-031**：对实际包验证 Unchain 消费者、固定 CLI/ACP、隔离档案和启动分支。先不登录，以真实固定 CLI 和回环试件验证工具发现、允许与拒绝、官方未登录门禁、关闭后的租约与旧响应、坏工具 ID、陈旧 Skill、无 Skill 和无工具对照、重复运行键、工具聊天第二条被拒及恢复未结算记录。已登录两套引擎的模型调度、真实工具提议、无工具聊天冷恢复及 Skill 语义由用户在 PuPu 测试档案中亲自验证。普通聊天以外的交付入口不调用此 API。

- **BC-032 / SEQ-028 / AC-052 CLI 设置与既有选择器**：账号登录、状态和刷新归入现有 Model Providers。模型菜单左侧按 Codex 和 Claude Code CLI 独立分组，右侧为对应已认证 CLI 返回的模型目录。仅界面使用 `openbox-model:<engine>:<encoded-model-id>`；聊天保存既有引擎身份，本轮原生模型仍通过 `model_id` 传给 Host。Provider 的显式变更经现有 catalog refresh 通知驱动更新，并按引擎和请求次序拒绝迟到结果。模型目录失效时阻止旧模型派发。只读 Skill 作为现有工具菜单的普通选项，界面值由选择器内部与工具 ID 分流；Skill 不能授予 SHA-256 权限。输入框上方不增加 CLI 控件。未完成的旧历史读取不能覆盖已切换到普通 API 的聊天，旧发送不能清空其他聊天的草稿。以针对性回归和同一包的实际 Model Providers、模型分栏和工具菜单验证；官方登录与消息由用户执行。

- **BC-033 / SEQ-029 / AC-053 PuPu 实际工具桥（QA 预览）**：沿用模型、工具、工作区选择器及聊天内审批/结果卡。renderer 只能发送 `tool_choice:{toolkit_ids,workspace_ids}`；Main 从 settings 解析并验证工作区，使用 sidecar 私有认证向 `/api/openbox/tools/v1/prepare` 请求封闭的 `{chat_id,operation_id,toolkit_ids,workspace_roots}`，获得 `{binding_id,descriptor_digest,tools,unsupported}`。Main 冻结 `openbox.tools.binding.v1` 后交给 Rust Host；CLI 的 `pupu_tools` MCP 仅持本次 chat/run 的独立 bearer，不能获得 sidecar 的控制权。当前只准入实际 Core `read/write/edit/glob/grep`；shell、LSP、web fetch、问题、Vault、MCP 和其他 toolkit 均显式不支持，不启动外部 MCP。工作区路径守卫不等同 C3 OS 隔离。
  Host 私有 claim/update/decision 通道不向 renderer 暴露。每次调用冻结 call/claim 身份，sidecar 通过实际导入的 `ToolExecutionHarness` 执行；真实确认或 code-diff 经 Host 投影到既有卡片，决定绑定原调用和 interaction。Main 提交封闭的 `openbox.tool.receipt.v1` 十二字段回执（schema、chat_id、operation_id、call_id、binding_id、descriptor_digest、toolkit_id、tool_name、arguments_sha256、result_sha256、status、result），实际 wire 大小受限。拒绝返回真实拒绝结果，自动允许的读取不伪造用户批准。每个已结束调用进入 `tool_history` 并由 Unchain 持久保存；`approval_history` 仅记录真实交互。
  SEQ-029：同一引擎/run 同步保留启动身份 → 异步 prepare → Host start → read → write 审批 → 允许或拒绝 → 回执及历史。相同输入并发重提共用一个准备与启动 promise，冲突拒绝；已完成启动进入有界 replay 缓存，缓存外旧键仍受 Host durable identity 拒绝新绑定。一次运行支持多个顺序工具调用，当前每个官方工具聊天仍只允许一个 operation，第二次需新建聊天。断线先同步 fence 调用与审批；关闭拒绝尚未消费的批准，已可能派发的效果记 Unknown，不自动重试。冷重启后已完成历史可回读；内存工具 binding 不恢复、未决不重做。普通 API provider、graph/subagent 的工具执行不走本次 QA 桥（N/A），无工具/只读 Skill 的原生续聊保留已有路径。
  AC-053：精确 Main→Rust→实际 pinned ACP/CLI→本地模型→实际 frozen sidecar/retained wheel，分别验证两引擎的 read→write allow/deny、两份独立 receipt、文件效果与重复/错身份/旧审批拒绝；真实模型请求与登录由用户亲自完成。包验收需核 app/Host/sidecar/wheel 摘要、同一 sidecar 的实际 ToolExecutionHarness/module origins 和 manifest，再在既有 PuPu UI 复测。初始状态 NOT_RUN，结果记录在 validation 与 PuPu 的 `docs/implementation/openbox-tool-bridge-plan.md`；未测项不能继承上游 PASS。

- **BC-034 / SEQ-030 / AC-054 CLI 原生 reasoning effort**：普通聊天复用现有 effort 控件。metadata inspect 接受引擎与可选原生模型 ID，读取真实 ACP `thought_level/select`，不固定 option ID 或档位。封闭响应在既有 auth/model_options/current_model/metadata_status 外增加 `inspected_model:string|null` 和 `reasoning_option:null|{id,current_value,options:[{value,name}]}`。指定模型时先在无工具、无 prompt 的元数据会话切换并回读；只有实际匹配的模型才能提供该模型的 effort，不以默认模型目录外推。renderer 过期响应按引擎/模型/request revision 拒绝，不清空已有模型目录。
  普通 start 可选 `reasoning_effort` 原生值。Host 在实际运行会话先设置/回读模型，再读取当时的 effort option、核对其成员、设置并核对回读值，全部成立后才可 prompt；不支持、无效、陈旧或未回读一致时拒绝 `OPENBOX_EFFORT_UNAVAILABLE`，不能静默换档或发模型请求。start/replay 的 `effective_reasoning_effort:string|null` 是已核事实，未指定为 null，不推断原生默认值。requested effort 属于 durable operation intent，重复键不得改变，Unchain 的 user.message/host.started 记录请求及有效值。原生 CLI 与 API provider 的 UI 偏好分开，不改写其他 provider 的已有选择。
  SEQ-030：选模型 → 当前模型元数据回读 → 选原生档位 → 冻结模型/effort/run → set model → read/set/read effort → prompt → journal/effective 回读；换模型立即使旧元数据和未决请求过期。相同 run 重提只回读，冲突拒绝；冷恢复保留已记录值，下一次运行重新验证，不能假设旧档位仍受支持。工具聊天一 operation 的 QA 限制沿 SEQ-029。无 effort 的旧历史/旧请求继续可读，不能自动声称已选择某档。
  AC-054：两个 pinned CLI 的本地真实 ACP metadata/set_config_option、有效和无效值、缺 option、切模型后目录变化、服务端回读不一致、重复/冲突键、同会话下一运行与冷恢复；loopback 模型 wire 观察所选 effort，仅 fixture，不调用厂商模型。再对同一安装包的既有 effort 控件做 CUA 选档/切模型/恢复验证，实际付费消息由用户发。初始 NOT_RUN；实施和证据在 PuPu 工具桥 plan 与 validation 中追加，不继承通用 API effort 测试的 PASS。


### BC-036 / SEQ-032 / AC-056 — CLI multi-turn tools

PuPu hook→Main executor→Rust Host→pinned ACP/CLI→per-turn MCP broker→unchanged frozen Unchain tool harness. Existing start/tool_binding/claim/decision/result shapes remain closed. New `pupu_tools_multiturn` capability explicitly gates lifting the frontend one-turn restriction; it must match the actual selected packaged Host. The first turn freezes toolkit IDs, authorized canonical roots and descriptor revision/tool list for the chat. Each following turn uses fresh run/binding/claim/call/interaction identity, keeps the native SID and revalidates mode/model/effort. Only owned processes may be closed. Other chats must not be interrupted or silently serialized by engine.

Direct adapter evidence (Sol, isolated pinned CLIs plus local model): Claude same-process session/load adopted a new URL/token; Codex returned success but used the old URL/token (old2/new0). Thus fixed session bearer or same-process successful load alone does not qualify turn fencing. Fresh adapter/CLI process + load original SID + reapply actual model used new endpoint only (old1/new1) while retaining real prompt history for both engines. Implementation uses per-chat/per-tool-turn owned ACP process, immutable run-scoped event reader, new broker endpoint/token, previous endpoint fence and confirmed owned-group cleanup before publishing terminal or admitting the next turn. The shared legacy text process stays intact. No string parsing of model output or blanket permission grants.

SEQ-032: prepare scope→first native session→native tool proposal→authoritative Unchain approval/result→fence broker→stop owned process/confirm cleanup→terminal→close sidecar binding→next new run loads same SID with new MCP lease→append new history. Duplicate same-run exact input replays; conflicting intent, busy same chat, changed tools/roots/descriptors, late/wrong approval, endpoint token from previous turn are rejected. Unknown/uncertain dispatch or cleanup never retries an effect and blocks unsafe continuation. New effort/model preflight errors before prompt must permit corrected new attempt without dropping prior SID/history. Non-tool followup on a tool-bound chat still uses its frozen tool scope so hidden old grants cannot survive.

Acceptance AC-056: exact final Host/Main/frozen sidecar/CLI/helper pair; two engines each 3 real native turns allow→deny→allow with independent receipts, original SID, provider-visible earlier user/tool history, current model/effort and actual sandbox file effects. Negative tests: stale approval to later run, duplicate/conflicting start, concurrent busy same chat, two chats on same engine (including reused native IDs/arguments), wrong binding, ack loss→Unknown and no duplicate effect, preflight refusal→corrected same-chat attempt, and old endpoint/token unusable after turn. Frontend: 3 turns append cards once, pending second-turn reload polls rather than resends, errors clear appropriately, tags/effort/API providers unchanged. Actual UI against isolated offline provider only, then original authenticated instance prepared without sending a model prompt. Cross-Host restart recovery is not asserted by item1; retain completed history, mark in-flight Unknown, and either independently prove safe resume or return an explicit supported-state refusal. Existing preview has no live cancel API: teardown/fencing evidence must not be described as cancel support.

All final combination, installed GUI and cleanup checks remain PENDING until actually run. Original red baseline: first real Codex6.2 high+Core turn completes, second rejects OPENBOX_TOOL_SELECTION_UNAVAILABLE before provider dispatch, `.local/multi-turn-qa/baseline-codex.log`.


BC-036 / SEQ-032 / AC-056 checkpoint result (2026-11-30): PuPu ordinary-chat multi-turn tools VERIFIED with exact Host dac23 + frozen sidecar9345 + V2 ASAR76997d2. Both real pinned ACP/CLIs used loopback model fixtures for three same-SID turns approve→deny→approve, unique turn bindings and receipts, physical write/no-write effects, full Unchain persisted event hashes and GUI cards/history. Sol independently reconciled 54 events. The same code pair was prepared in the existing authenticated PuPu instance with fresh consuming-process provenance and no agent vendor request/login; prior native state hashes unchanged. See `/Users/red/Desktop/GITRepo/PuPu-openbox-tags/docs/implementation/openbox-cli-multiturn-plan.md` and retained `.local/multi-turn-qa/` evidence. This result does not qualify vendor service behavior, live cancel, or cold Host restart continuation; those scopes remain outside item1.

### BC-037 / SEQ-033 / AC-057 — scoped ACP tool-run cancellation

Authenticated `POST /v1/offline/cancel` accepts only `{chat_id,run_id}`. Capability `pupu_tools_cancel:1` applies only to tool-binding runs with an owned ACP process, not legacy shared-process chats. The CLOSED response is `{schema:"openbox.offline.cancel.v1",status,cleanup,effects}`. `cancelled` means the owned process group was confirmed stopped; `unknown` means cleanup could not be confirmed, `already_terminal` preserves an existing terminal outcome, and `unavailable` leaves a shared-process run untouched. `effects:unknown` does not undo previous effects. Exact repeat returns the recorded cancellation result; foreign identity refuses.

SEQ-033: Main fences dispatch, interactions and its own worker first; Host fences the broker and native interactions, sends ACP cancellation, then terminates and verifies only the owned process group. Prompt/effect outcomes remain Unknown and are not retried. A late response cannot authorize the fenced broker. Cancellation and completion races are conservative; no claim of remote effect reversal or isolation is made.

AC-057: source and localhost pinned-native fixtures validate pending questions and broker approvals, stale replies, running cancellation and independent other-chat progress; exact package and actual UI/sidecar cleanup remain NOT_RUN until independently qualified.

### BC-044 / SEQ-040 / AC-064 — completed generic tool-session cold recovery (Host side)

**Scope and switch.** Cold recovery applies only to `--offline-pupu-chat-acp` generic tool chats that the running Host instance does not own (the Host restarted), and only when Main starts that Host with the trailing opt-in flag `--pupu-tools-cold-resume`. It is off by default. The authenticated `/v1/offline/capabilities` answer is the *instance* capability: `pupu_tools_cold_resume:1` only for an opted-in PuPu chat Host, `0` otherwise (official chat, other modes, or PuPu chat without the flag); the CLOSED shape is unchanged. The one-shot `--offline-capabilities` probe reports what the binary supports when opted in on this platform; Main must admit cold recovery from the instance answer of the Host it actually talks to and must not require the two to be equal. When not supported the Host refuses a cold continuation with `OPENBOX_TOOL_SESSION_RESTART_REQUIRED` before any native work.

**BC-044 identity.** Main sends the CLOSED `openbox.tools.binding.v2` with a 64-hex opaque `scope_digest`; v1 bindings keep warm multi-turn behavior but are never cold-recoverable. When a v2 run completes with confirmed owned-process cleanup the Host persists in the run record a `recovery_identity` (`openbox.cold-recovery.identity.v1`): contract `openbox.cold-recovery.v1`, host mode, engine, the pinned executable closure (`pinned_closure`: the same adapter/CLI/Node/helper SHA-256 constants `Process::spawn` verifies), principal (`uid` + canonical private state root), fixed native session configuration (permission mode, cwd, `_meta`, MCP server name), the request's Skill snapshot metadata, and the binding schema/revision/scope digest plus a digest of the exact tool descriptors. It also persists `effective_config` = `{mode, model, reasoning_effort}` read back from the adapter's own `configOptions` after the Host applied them. A run becomes a generation only if mode and model were actually read back (effort may be null when the adapter exposes no effort option; that null is then what is compared). A per-chat generation record `{generation, run_id, seq, identity_digest}` points at the latest settled run; runs carry a monotonically increasing `seq`; a later run that failed with `no_request_sent` does not supersede it. Records are validated when state loads and an inconsistent or altered record refuses the whole state (`invalid recovery generation`). `identity_digest` is an unkeyed integrity check against accidental corruption, not an authenticity guarantee against a writer of the private state directory. Credentials and broker tokens are never part of the identity. In `pupu_chat` the model endpoint is a PuPu-owned loopback port with no vendor account in the Host, so the Host principal is `uid` + private state root; workspace roots, toolkit IDs, policy and any provider/account SecretRef identity reach the Host only through Main's opaque `scope_digest`, which Main must compute from them (H08-A checkpoint 1 for those fields is Main's evidence, not the Host's).

**Cold admission.** The Host requires: a generation record whose run is the chat's latest sequenced run, `completed`, and still matches its digest; an identical freshly computed identity; a requested `model_id`/`reasoning_effort` that is absent or equal to the persisted effective value. It then spawns a new owned ACP process with a new broker lease, requires native `loadSession`, loads only the original native session ID, re-applies mode/model/effort and requires the read-back effective configuration to equal the persisted one. Every generic rebind, warm or cold, refuses when `session/load` replays no prior user message (observed with Codex 0.172 when its history stores are missing): this checks for non-empty history, not for complete history. Any failure refuses before any prompt, keeps the original thread binding and never falls back to `session/new`; descriptor/scope drift detected by the earlier rebind check refuses with `OPENBOX_TOOL_SELECTION_UNAVAILABLE`. History replayed during load is drained by the reader barrier before the load response resolves, counted into the new run's `native_load`, and never attributed to a run, approval, proposal or receipt. In PuPu chat mode Claude's permission mode is set through `session/set_config_option` (configId `mode`) and read back like Codex's; that read-back is the adapter's own state after the SDK accepted the mode, not an independent CLI probe. Official chat keeps `session/set_mode`.

**Start and Stop.** Every start is a small state machine in a synchronous start registry keyed by run ID and bound to its chat: `Queued` (registered before waiting for admission) → `Admitted` → `Dispatched` (the fence, taken under the state lock immediately before the run record is written as `running`), or → `Cancelling` → `Cancelled(result)`. Stop decides with one transition on the same entry while holding the state lock, and a start ends with one atomic settle, so a Stop that reports success and a dispatch are mutually exclusive by construction. Stop of a `Queued`/`Admitted` start (including one already failing and cleaning up) drops it at its current await (admission wait, process spawn, `session/load`, mode/model/effort RPC), kills and verifies its owned process group, and returns `{status:"cancelled",cleanup:"confirmed"|"not_applicable",effects:"unchanged"}`; the start returns `OPENBOX_CANCELLED_BEFORE_DISPATCH`, writes no run record and removes a thread it created. A Stop for a run ID the Host has never seen leaves a tombstone with the same answer so a later start of that run ID is refused. Final Stop records are never forgotten for the Host's lifetime: beyond 4096 the oldest move to a compact archive (128-bit run ID and chat digests plus an outcome code; about 50–70 bytes per entry including hash-table overhead), which still refuses a late start, still answers a repeated Stop identically and still refuses another chat. The archive has no cap: it grows only with Stops of run IDs that never dispatched, which only the authenticated local Main can send (about 70 MB per million such Stops); a cap would reopen a stopped run ID, so none is applied. A duplicate of a queued start follows that exact registration (identified by its registration order) for as long as it is pending, including after winning admission first (it yields admission back and keeps following), and ends with its Stop; when the followed registration leaves the pending phases or its signal is gone, the duplicate re-evaluates its own registration (follow a newer pending registration, replay the recorded run, or register itself) and never follows a stale signal. **Stop records are not persisted: after a Host restart a stopped run ID is unknown to the Host. Main must never resubmit a run ID it has stopped (PuPu integration requirement); a resubmitted stopped run ID after restart would be treated as a new start.** The start rolls back durable state (a thread it created) before its Stop result becomes visible. All records are bound to the requesting chat: a Stop or start for the same run ID from another chat is refused with `run identity conflict`. Stop of a `Dispatched` run uses the recorded run (SEQ-033); Stops of different runs never wait for each other and Stop never takes the admission lock.

**Client disconnects.** Every authenticated offline session operation (start, Stop, approval respond, question respond, tool claim/update/decision, poll) and engine-control runs on its own task; the HTTP handler only awaits it. A client that disconnects (timeout, Main restart, closed window) therefore never abandons an operation mid-await with a registration, lock, owned process or half-written state behind it. A disconnected start continues exactly as if the client were still waiting: it may queue, be admitted, recover and dispatch its prompt. Its outcome is retrieved later through the existing paths: a same-run start replay returns the recorded `{run_id, thread_id}`, poll returns the run, and Stop applies to it (pre-dispatch: `cancelled/unchanged`; dispatched: SEQ-033). Main must treat a start whose response it did not receive as possibly dispatched and resolve it by replay or Stop, never by starting the turn again under a new run ID. A disconnected start that reaches a tool approval keeps the chat busy and its owned engine process alive while it waits; the broker bounds that wait at 300 s, after which the call answers "Tool outcome unknown", the turn ends, the owned process is cleaned up and the run settles Unknown (the chat then stays busy per SEQ-033). **PuPu integration requirements:** Main persists the chat ID and run ID before it sends a start; after a Main restart it resolves every persisted, unsettled run by same-run start replay or poll and then answers it, Stops it, or waits for it — never by starting a new run ID for the same turn. A Host-side reaper (e.g. treating a run nobody has polled for N seconds as stopped) is deliberately not implemented: it would stop runs a slow or backgrounded Main still owns, and the 300 s broker bound already limits how long an orphaned approval can hold a process; if one is added later it should be an explicit, opt-in lease renewed by Main's polling.

**Known trade-offs (coordinator default choices pending HAOXIANG's confirmation).** (1) The switch is default-off (M2). (2) Cold recovery refuses Skill, model and effort changes that a warm rebind of the same Host would apply (M3); this matches the H08-A rule "configuration or Skill change: refuse before dispatch" and is kept deliberately. (3) A Stop that lands after the fence is a running Stop: Unknown even if the prompt had not yet been written, the start then never writes it, and the chat stays busy and is not cold-recoverable (N3). How a chat is released after Unknown is outside this contract (it is the existing SEQ-033 behavior).

SEQ-040: generic run completes → broker fenced → owned process group cleanup confirmed → run `completed` and generation record written atomically → Host exits → new Host (opted in) validates persisted generations → Main resolves current scope and prepares tools → Host compares identity → new process + new broker → `session/load` original SID → replay ≥1 user message → mode/model/effort applied and read back equal → fence → run recorded `running` with `cold_recovery.{from_generation,from_run,identity_digest}` → prompt. A run in flight at restart is `unknown`, blocks the chat (`chat busy`) and its approvals are rejected; nothing is retried. Same run ID with identical intent returns the recorded result without dispatch; changed intent is a conflict. A later unsettled or failed-after-dispatch run, a missing/altered generation record, changed identity or configuration, unsupported/failed load or an empty replay refuse before prompt.

**AC-064 evidence.** Host-only, on macOS arm64 with the pinned Codex ACP 2.12.1 / Codex CLI 0.172.0 and Claude ACP 0.113.0 / Claude CLI, a loopback fixture model and a stub executor. The evidence for a given head is the immutable candidate directory `OpenBox-c1/.local/cold-recovery-candidate-<commit>/` (`MANIFEST.json`: binary SHA-256, per-file source SHA-256, platform, toolchain, pinned native digests, commands; `logs/`); hashes quoted in earlier revisions of this section belong to earlier heads. Tests: `generic_cold_recovery_matrix_offline.py` (three generations on one native SID with the prior turn in the recovered model input; scope/descriptor/v1-on-v2/Skill/model/effort drift, legacy v1 chat, missing and corrupted native history, tampered identity refused with zero model requests; Unknown at restart; same-run replay; late results and re-claims; concurrent cold starts; Host SIGKILL during an in-flight cold start; old broker endpoint gone; prior run record unchanged), `generic_cold_recovery_counterexamples_offline.py` (black-box; fails on the cold-A WIP build and on the first PR head for the warm-path case), `generic_cold_recovery_stop_offline.py` (default-off switch; per-mode capability; real native barrier: Stop of a queued start, of a stalled recovery and of another chat; foreign-chat Stop/start), and `start_registry_tests` (deterministic unit tests of the registry's state-transition table: every order of register/admit/fence/stop/seal on one entry, chat binding, archive; they do not cover the async glue in `start()`/`cancel()` or await interleavings, which the black-box stop test exercises at its real barriers). CI covers the Rust unit tests on macOS; the offline tests run locally only. Pre-fix counterexamples are run with the same scripts and `OPENBOX_COLD_RESUME_FLAG=0` (builds older than the opt-in flag reject the extra argument); the evidence directory records which pre-fix binaries were used and their outcomes. The tool executor is the test itself: "deny executes zero" means the Host delivered the deny decision, accepted exactly one result for the call and no second claim or result; Model and effort drift are tested with values the fixture catalogs do not offer (Codex reports no effort option, so its effort case compares a value against null); valid-but-different values are NOT_RUN. NOT_RUN: PuPu Main/sidecar/retained wheel exact pair, GUI, vendor model/auth, official-chat Codex instance capability (nested Seatbelt), a timed Stop between fence and prompt.

### BC-046 / SEQ-042 / AC-066 — H08-B0 versioned context handoff projection (dry run)

Tracked by haoxiang-xu/PuPu#510. Numbers registered here: BC-046 / SEQ-042 / AC-066 (H08-B0); BC-047 / SEQ-043 / AC-104 are reserved for H18 (haoxiang-xu/PuPu#511) on the native line. BC-045 / SEQ-041 / AC-065 belong to C3 slice 1 (OpenBox PR #7).

BC-046: `crates/openbox-handoff` is a pure library plus a dry-run CLI (`openbox-handoff-preview <source.json> <request.json>`, `--matrix`). Input is a CLOSED `openbox.handoff.source.v1` envelope that carries `unchain.journal_event.v1` records from a pinned producer (only `unchain@9fa24966c269…` is accepted), with chat ID, execution ID, binding ID and revision, a watermark that names the last carried event, and each event's `checkpoint_event_sha256` digest; and a CLOSED `openbox.handoff.preview_request.v1` naming the target (`codex-acp`, `claude-acp`, `openbox-native`), a byte budget, the expected chat and binding revision, and an inclusive `store_seq` range. Output is a deterministic `openbox.handoff.preview.v1` (items with source roles and per-event references and digests, withheld fields, used capabilities, the target wire value, its canonical byte count and SHA-256) or a typed `openbox.handoff.error.v1`. The capability matrix is `openbox.handoff.capability_matrix.v1` (representable / wire_verified / unsupported / unknown).

SEQ-042: read source → closed-schema and version check → producer pin → per-event digest, contiguous `store_seq`, single execution, `run_id` = attempt → watermark = last event → request chat and binding revision equal the source → range inside carried events → per-type closed payload parse → pair every tool call with its start/result inside the range; a call without result closes as Unknown (started) or unfinished (not dispatched) only when its run's terminal is in the range, otherwise `incomplete_tool_pair` (or `run_in_progress` at the watermark) → no event of a run may follow its terminal (`lifecycle_invalid`) → a run whose terminal is not `run_completed` with a status that trims and case-folds to `completed` (Unchain's `_terminal_succeeded`) gets a `run_interrupted` record → withhold execution authority (`execution_subject`: approvals, fences, route manifests) and opaque secret handles in arguments and results → a result above the producer's 16,000-byte inline limit must be the producer's `{preview, full_output_ref, content_bytes, content_sha256}` wrapper bound to the payload's reference, size and digest; its preview (a raw byte prefix of the canonical result that can carry or cut through a secret handle) is never parsed or forwarded, the item shows only the artifact ID, size and digest, is marked `source_complete: false` and records `result.preview` as withheld (`unverifiable_partial_preview`); `truncated` reports only this projection's own clipping; the payload reference must also appear in the event's `resource_refs`, and the wrapper's reference must equal it as a whole object → **secret handles:** structured `unchain.opaque_secret_handle.v1` objects in arguments and inline results are withheld (an object of any other handle schema version is not withheld; its schema text triggers the refusal below); any forwarded text (user and assistant text, tool arguments and inline results at any depth including keys, tool names, call IDs, termination reasons, the chat ID) that contains `unchain.opaque_secret_handle` refuses the whole selection with `secret_handle_in_text`, checked on the unclipped text because canonical key order puts a descriptor's `handle_id` and `label` before its `schema`; no forwarded text is parsed or stripped; exact known handle-ID matching in text (an optional supplementary check) is deliberately not implemented → user and assistant text is kept whole or the selection is rejected (`content_too_large` above 8 KiB per message); tool arguments (1 KiB), tool results (2 KiB) and termination reasons (256 B) are cut with `truncated: true`, keeping `arguments_sha256` and the full-output artifact digest as evidence → render the target wire: one record per line, `#<refs> <source role> [<kind>]: <JSON string>`, where the JSON string also escapes U+0085, U+2028, U+2029 and the bidi controls (U+061C, U+200E/F, U+202A–E, U+2066–9), so no text can contain a raw line break or forge another record, role or the footer; identifiers (which reach the header) reject the same characters (ACP; the native target uses the same record lines inside role messages) → reject over budget. It has no step that calls a model, executes a tool, creates a native session, or reads or writes a binding.

AC-066 (this slice): golden previews for three producer samples × three targets are byte-stable, and a fourth sample, chat-d (Unchain's SQLite store), puts a handle descriptor into tool arguments, an inline result string, a string in a list and a termination reason (each refused), names a handle in an assistant message (not claimed), and holds structured handles in results of exactly 16,000 bytes (inline, withheld) and 16,001 bytes (out of line) (chat-c is written through Unchain's real SQLite store and holds two results above the inline limit: one with a secret handle near the start of the producer preview, one whose preview is cut inside the handle object); the samples are regenerated byte-identically from Unchain 9fa2496 by `crates/openbox-handoff/fixtures/generate_unchain_samples.py` (real `CanonicalSemanticEventProjector` / `DurableEventSink` / `DurableToolBoundary` path; in-memory stores for chat-a/b, Unchain's SQLite store for chat-c; no model). Negative cases: wrong source/request/event schema version, unbound producer, unknown target, unknown fields at envelope, request and payload level, missing event, range outside the source, inverted range, tampered event (digest) and re-sealed tampered text (content digest), duplicate event, wrong watermark, other execution, run ID of another attempt, other chat, stale binding revision, four range cuts that split a tool pair, an open call at the watermark, attachments, interaction and unknown event types, non-text final message, over budget and invalid budget; plus, after the PR 8 acceptance review: forged record/role/footer text (M1), `run_completed` with a non-`completed` or missing status (M2), a 100 KB termination reason (M3), user and assistant messages over 8 KiB and exactly at 8 KiB (M4), secret handles in results, tool start/result naming another tool, a second result, a second start, a start after the result, a second call, unbound or non-artifact result references, projected results, two terminals in one run, workflow and unknown lifecycle fields, invalid tool and event identifiers, a repeated event ID, a wrong user role, wrong `content_bytes`, extra final-message fields, `attachment_refs`, wrong producer event schema or digest function, a wrong watermark event ID, the budget ceiling and long arguments/results. `crates/openbox-handoff/scripts/mutation_check.py` removes or weakens each of 49 validations in turn; the suite must fail for every one (49/49 at the current head, including the handle-in-text refusal, the 16,000-byte inline boundary and the resource_refs cross-check added after acceptance pass 4, including the out-of-line result handling added after Codex's independent review, including the selection digest, secret handles in arrays, attempt/generation reference versions and the line-break escaping added after acceptance pass 2). It runs per package, so it cannot see the canonical key sort, which only matters when the workspace build unifies `serde_json/preserve_order`; the three-platform workspace tests cover that case through the golden files. The "source bytes unchanged" assertion is kept as a guard, though the API takes the source by shared reference. The library depends only on serde, serde_json and sha2 and names no process, network, filesystem or environment API (`tests/no_effects.rs`).

Artifact IDs are assigned by the producer's repository (Unchain's SQLite store derives them from the operation), so B0 does not recompute them: it checks their kind and identifier shape, requires the payload reference to appear in the event's `resource_refs`, and requires an out-of-line wrapper's reference to equal it as a whole object; content is bound by `result_sha256`. CI coverage: the handoff tests run on ubuntu and windows in the `check` jobs and on macOS arm64 inside the `host-macos` evidence job, whose `cargo test --workspace --locked` log (artifact `logs/cargo-test.log`) shows openbox-handoff unit 1, no_effects 2 and projection 37 passing. Deliberate choices: the assistant text of a failed attempt is kept and followed by its `run_interrupted` record, whereas Unchain's canonical history drops it; B0 keeps more fact and labels it. In the native target, tool and system records ride under the assistant role as text (decided again in B1). The lifecycle allow-list is the producer's `_SAFE_RUNTIME_FIELDS` plus `run_id`, minus the workflow fields that B0 rejects as unsupported.

Not claimed by B0: protection of text that mentions a handle ID, label or scope without the schema mark (unknown, transformed or split identifiers, arbitrary labels; for example an assistant message that names the ID, which chat-d attempt-5 shows is forwarded), or plaintext secret values in free text, which are the producer sanitizer's responsibility; B0 is not general text DLP. Historical text never carries credential or approval authority into a new binding (execution subjects are withheld and nothing is reconstructed from text); tamper resistance (`event_sha256` is recomputable; only user messages are also bound by the producer's `content_sha256`); that any target consumes the preview as history (H08-B1, haoxiang-xu/PuPu#516); creating a fresh target session or scope; binding to the live Unchain producer or PuPu's selection flow (H08-B2, haoxiang-xu/PuPu#517); attachments, interactions, workflow-scoped runs or reasoning. `wire_verified` is only claimed for the ACP text prompt carrier (AC-056), not for history semantics.

### BC-048..050 / SEQ-044..046 / AC-067..069 — Goose foundation (planned, NOT_RUN)

Scope: PuPu dev mode only, behind an explicit switch with its own profile and binding; normal routes are unchanged (owner direction 2026-12-04).

Tracked by haoxiang-xu/PuPu#549; design in [goose-architecture.md](goose-architecture.md). Numbers registered here; nothing below is implemented or tested.

BC-048 (Goose binding and gateway-only execution): the Host starts the pinned `goose acp` in an empty Host-owned directory with an isolated `GOOSE_PATH_ROOT`, an allowlisted environment (`GOOSE_MODE=approve`, `GOOSE_DISABLE_KEYRING=1`, `GOOSE_TELEMETRY_OFF=1`, provider keys, the provider credential as a process-scoped variable), no `--with-builtin` and no scheduler, and a generated config with `extensions.developer.enabled: false` (a recipe's extensions are added to the default builtins on the ACP path, so the recipe alone does not remove `developer`); the provider is on a named allowlist (v0.2.1: `openai`, `anthropic`, API key only; any provider whose auth uses a CLI, OAuth or device flow, e.g. `azure`, is excluded); the ACP session `cwd` is the same empty start directory, outside the gateway's workspace roots; the generated config has no `slash_commands`; user text whose first word after `/` matches a command or alias Goose advertises, and any text starting with `!`, is refused on the Goose route (`goose_command_prefix`), other `/` text passes through; the gateway token is per binding generation and revoked when it ends; the session's only extension is the per-binding OpenBox gateway (recipe extensions for Builder Agents, `_meta.enabledExtensions` for chat). Preflight named checks (`developer_absent`, `extensions_equal_gateway`, `tools_all_gateway`, `config_matches_generated`, `mode_is_approve`, `provider_allowlisted`, `no_system_config`, `no_custom_providers`, `no_plugins`, `no_skills`, `no_slash_commands`, `budget_effective`, `permission_store_empty`) refuse on any failure; extension and tool readback repeats before every prompt. A supervisor process scan that sees a Goose child fails the run, as after-the-fact detection with blind spots (short-lived and `setsid` children), not as prevention. Goose permission requests get `allow_once` only for a gateway tool of the current binding, otherwise `reject_once`; `*_always` is never chosen.

SEQ-044: admit binding → start Goose (own process group) → `initialize` → `session/new` with projection → preflight readback → first prompt → permission request answered by rule → MCP `tools/call` at gateway → OpenBox invocation ID assigned; Goose call ID attached by (session, tool, arguments SHA-256) pairing when unambiguous, else `unknown` → invocation core (SEQ-046) → MCP reply → turn end; Stop sends `session/cancel`, cancels open invocations, kills the group, confirms exit. On a Host hard crash nothing in the Host runs: Goose and workers rely on stdin EOF (Host pipes close-on-exec; workers watch stdin independently of tool execution; Goose's EOF exit is NOT_RUN), and the next Host start confirms each recorded child (PID, group, start time, digest) gone or records its termination `unknown`, never `killed`.

AC-067: §13 of goose-architecture.md (offline fixture provider, then packaged consumer, then one authorized real-model run) plus each negative case listed in §13 item 5. Each refusal must dispatch nothing and return a typed reason; the ambiguous-pairing case must run under its OpenBox invocation ID with `goose_call_id: unknown`. Host hard-crash cases (goose-architecture.md §6.10): Host SIGKILL with Goose idle, waiting on a provider, with a gateway call in flight, with a worker blocked mid-invoke running a `shell` child (EOF must still be seen by its stdin watcher), with a sibling process that would inherit a Host pipe if it were not close-on-exec, and with a `setsid` child; each ends confirmed gone or recorded `unknown`.

Status (2026-12-05, PuPu#522 S2, revised after the security review in openbox channel message 72): BC-048/SEQ-044 implemented for the dev chat path in `apps/openbox-host/src/goose_dev/adapter.rs` and `devapi.rs` (`--dev-goose`, frozen `/v1/dev/goose/*`). Actual-goose evidence (official v1.61.1 binary, offline loopback fixture provider) in [evidence/goose-522-s2](evidence/goose-522-s2/evidence.json). What the evidence and the code establish, and what they do not:
- **Run attribution.** Every gateway call is attributed to the active run (`session/run/attempt`); with no active run a Goose call is refused. `poll`, `respond` and `cancel` act only on that run's invocations, and `cancel` stops the shared Goose turn only when the run is the active one.
- **Stop before the prompt** (after the S2 acceptance). Stop latches the run before it awaits anything and clears the gateway caller; the latch is checked after Goose startup, before the caller is installed, before the preflight, and under the stdin lock immediately before `session/prompt` is written. A Stop held at Goose startup or at the prompt preflight ends the run `cancelled` with no provider request and no invocation; with the latch checks disabled the same case completes the stopped run (`review-probes/stop-phase-negative-control.json`). Pinned Goose ignores `session/cancel` when idle, so this latch is the Host's.
- **Tools.** `tools_all_gateway` reads back the session's *extension* tool set only; it does not read back every tool the model is offered. At `66a0e6c` Goose always offers `load_skill` and lists its two built-in skills (`goose-doc-guide`, `web-search`); this is an explicit limit of the dev experiment: exposed only, every `load_skill` call answered `reject_once`, no execution authority added. The evidence asserts the model's tool list on the provider wire.
- **Skills and plugins.** In this slice they are checked in every folder Goose reads, before every prompt; a same-user process outside OpenBox could still change them inside a turn. S3 removes that window by denying Goose any read of those folders in the sandbox.
- **Network.** The offline sandbox allows only the provider port and the gateway port on loopback; every other address, other local services and redirects to other ports are refused. The provider's final target must keep the checked `http://127.0.0.1:<port>` origin (`base_path` must be a plain relative path). The no-real-provider statement holds for this controlled setup: it assumes the process listening on the provider port is the fixture, not a relay to a real provider. A future D3 window does not inherit these rules.
- **models.dev** is blocked by the sandbox; the absence of a catalog file in the Goose home is a consequence, not a packet-capture proof.
- **Config and budgets.** `read-all` is Goose's effective config view, not a complete read-back of the process environment; `budget_effective` is established by the fixture wire capture (`max_tokens` = 512) for this configuration, not as a runtime guarantee for any configuration.
Builder projection (BC-051) is S3.

BC-049 (tool environment and worker protocol): `openbox.tool_environment.v1` records (§7.1) for Python and Rust are immutable and pinned separately; workers speak the §7.3 JSON-lines protocol (`describe`, `invoke`, `question`, `service`, `outcome`, `cancel`, `query`); `describe` grants no authority; arguments are frozen at admission; no retained tool constructs an Unchain Agent, KernelLoop, ToolExecutionHarness or RunState.

Status (2026-12-05, PuPu#522 S1): implemented for the dev experiment in `apps/openbox-host/src/goose_dev/` (`env`, `worker`) and `workers/`; actual-worker evidence (26 cases after the S1 review and acceptance fixes, Goose not involved) in [evidence/goose-522-s1](evidence/goose-522-s1/evidence.json). AC-068 items covered there: real CoreToolkit refusals (existing file not read first, nonexistent parent, outside the workspace) are `failed` outcomes, never successes, and a valid read→write succeeds; actual interpreter, `sys.path`, imported module files and binary digests; changed lock/binary refused; worker killed after `invoke` → `unknown`, not re-sent; import audit. Goose itself is S2.

SEQ-045: admission resolves environment revisions → supervisor starts one worker per environment per binding generation → `describe` digests must equal the environment record → invocations → binding end stops workers and confirms exit.

AC-068: Python `core.read`/`core.write` and Rust `file_sha256` through the same protocol with actual interpreter, `sys.path`, imported module files and binary digests recorded; a changed lock or binary refuses admission; a killed worker after `invoke` yields Unknown and is not re-sent; import audit shows no Unchain Agent/kernel construction in the worker.

BC-050 (shared invocation core): every entry (Goose via gateway, direct call, Flow executor, listener) creates one invocation with caller, binding, environment and policy revisions and an arguments SHA-256; outcomes are `completed | failed | denied | cancelled | unknown`, recorded once; late results are stored as `late` and never delivered to another call; approvals bind to the invocation and expire.

Status (2026-12-05, PuPu#522 S1): implemented in `apps/openbox-host/src/goose_dev/core.rs` and `gateway.rs`; the same evidence covers approval expiry, foreign/stale/mismatched/repeated approvals, approval reuse across a policy revision, cancel during approval, cancel during execution with a `late` outcome, direct-vs-gateway equivalence, Host SIGKILL (workers exit on stdin EOF) and next-start `unknown` without re-dispatch; after the S1 review also the Goose credential refused on every control route, an MCP disconnect during approval cancelling it with nothing dispatched, and tool children killed with a dead worker's group (by the supervisor, or at next start). After the S1 acceptance: a cancel or close accepted before dispatch is latched in the same critical section that writes dispatch intent, so nothing reaches the worker; the worker `invoke` carries the decided `approval_ref` (unit tests on the Host wire; the actual workers do not echo it). Pairing with Goose call IDs is S2.

SEQ-046: admit → policy → (approval wait, bounded) → intent written → dispatch → outcome written → reply or `late`.

AC-069: the same tool through a direct call and through Goose produces equivalent records; approval expiry, foreign approval, approval reuse across a policy revision, cancel during approval, cancel during execution and a late result are each refused or recorded as specified.

### BC-051..052 / SEQ-047..048 / AC-070..071 — Recipe and Builder on Goose (planned, NOT_RUN)

Tracked by haoxiang-xu/PuPu#550; decision in [ADR-0007](decisions/0007-recipe-execution-on-goose.md), mappings in [recipe-compatibility.md](recipe-compatibility.md). Nothing below is implemented or tested.

BC-051 (Agent node projection and Builder preflight): in v0.2.1 a `schema_version: 1` Agent document with one Agent node and a PuPu-store engine binding record (`engine: goose`, keyed by resource ID and draft digest) projects, per run, its v1 `kernel` into an ephemeral Goose recipe with instructions (bindings already substituted), allowlisted provider/model, optional `max_turns` and response schema, and `extensions` equal to the per-binding OpenBox gateway only; the generated Goose config disables the default `developer` builtin (recipe extensions are additive on the ACP path). The projection never contains `retry`, `sub_recipes`, `parameters` or other extensions, has its own digest recorded with the run, and is never stored as a Goose recipe file. Preflight refuses before dispatch with the typed codes in recipe-compatibility.md §4, including `kernel_not_upgraded`, `budget_unverifiable`, `budget_not_preservable` and `goose_command_prefix`, maps `output_tokens` to `GOOSE_MAX_TOKENS` and `context_window` to `GOOSE_CONTEXT_LIMIT`, and runs every BC-048 check (`developer_absent`, named provider allowlist, session cwd outside workspace roots, `no_skills`, `no_slash_commands`). The provider credential path is owned by #523. Scope: PuPu dev mode only; every refusal applies to the dev experiment, and the same definition keeps running on its current route. No document is rewritten; `schema_version: 2` belongs to #535.

SEQ-047: load revision → validate schema version and digest → read engine binding (stale or missing refused) → preflight refusals → resolve bindings → merge user-selected toolkits → freeze binding → project → SEQ-044.

AC-070: golden projections for E1 (Explore, after legacy upgrade) and a v1 single-Agent document with an engine binding; each refusal code once, including a stored built-in with `kernel_draft`; a fixture-provider wire capture showing the request's output cap equals `output_tokens` (512 for E3's input); the document stays byte-identical after the engine binding is written; a Goose recipe import with `retry`, `sub_recipes`, foreign extensions or `file` parameters is refused.

Status (2026-12-05, PuPu#522 S3): BC-051/SEQ-047 implemented for the dev experiment in `apps/openbox-host/src/goose_dev/projection.rs` and the `builder` path of `devapi.rs`. Unit tests use Builder documents produced by PuPu `ddfebe31`'s own modules and saved by its store with Unchain `4566816` (Host digest = store draft digest). Actual-goose evidence in [evidence/goose-522-s3](evidence/goose-522-s3/evidence.json): the §13 scenario started from a Builder Agent, deny, per-run tool restriction, literal template text, each refusal code before any Goose process, process-wide budget refusal (Builder after chat, and after the S3 acceptance also chat after Builder); Start mappings followed and End mappings checked (only the default `{message}` End mapping is accepted, matching the frozen run output; renamed or multiple End outputs are refused before dispatch); Stop held at Goose startup or at the prompt preflight carried over from S2. The engine binding record written by PuPu is S4. S4 Host changes: OpenBox's Rust tool is PuPu dev toolkit `openbox.dev` (a PuPu-saved Builder Agent reaches it); a run needing other process-wide budgets gets a new Goose process instead of a `budget_not_preservable` refusal (the idle one is stopped first, Goose sessions do not carry over); the S1 tools probe and its control surface exist in debug builds only.

BC-052 (Flow executor, v0.2.2): executes Skeleton v1/v2 graphs as an exclusive DAG; selected-only If/Switch; Code nodes in pinned Python environments; Tool Call nodes through the BC-050 core; Workflow Call only from the admitted frozen snapshot; each Agent node is one Goose session through BC-051; never calls a model itself; uncertain node outcomes are `outcome_unknown` and never replayed.

SEQ-048: admit with frozen dependency snapshot → node loop (bind inputs → execute by node type → record outcome) → End output completes the root; Stop stops admission, cancels the current node and records outcomes.

AC-071: E3 (a1→a2 exact text hand-off with two models; `context` supplied as `null` and shown as dropped), E4 (provider-free Workflow with zero model requests, each branch selected once, unselected nodes record nothing) and E5 (pinned revision after a newer publish); Stop and crash at each node type.

### Official CLI authentication and Stop readback (PuPu BC-624/625)

BC-624: the pinned Claude official-chat ACP response error code `-32000` maps to
`OPENBOX_AUTH_REQUIRED` in the existing Start refusal or run Poll `error`
string. No provider message or error data is forwarded by this mapping.
The code identifies an authentication requirement, not a verified OAuth cause
or a replay decision. After an uncertain prompt, the original run remains
`unknown` and dispatch evidence remains independent.

SEQ-624: correlate the ACP response → classify the structured code → record the
bounded error against the current operation → expose it on the original
chat/run. Recovery is user-operated; no automatic Start retry.

BC-625: the existing same-chat/same-RID Stop response
`openbox.offline.cancel.v1` reports status, cleanup and effects separately.
When process exit is confirmed, the run journal retains both
`process_cleanup: confirmed` and the matching `cancel_result`. Poll keeps
the run state and error; a repeated Stop reads back its existing receipt.

SEQ-625: fence approvals → mark the run Unknown → cancel and reap the owned
process → persist cleanup and receipt together → return the same receipt on
repeat Stop.

AC-624: test the correlated structured Claude auth code, reject message-only
or incorrectly typed lookalikes, and verify the mapping omits raw provider
metadata. AC-625: verify cleanup evidence in the journal, repeat Stop and
original RID Poll with effects still Unknown and the pending approval absent.
