# 接口、边界与行为对照

本轮没有改动 Python/PuPu 的 producer 或 consumer。以下区分 M0 已实现接口和后续设计合同。
Python 与 Rust 的持久化、provider wire、Protobuf 尚未做兼容性承诺。

**编号规则（H01，2026-12-02）。** BC/SEQ/AC 是全项目共用账本。平台与 PuPu 线按顺序分配
AC-001–099；原生 Rust 线新增的验收项从 AC-101 起分配，避免两条线并行时撞号。
原生 M3 的预算/Trim 对照原记作 AC-053，与平台 PuPu Core 工具桥 AC-053 冲突，现改为 AC-101。
平台的 AC-053 保持不变。BC/SEQ 的新增编号在两线合并前先在本节登记占用。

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

## BC-003：IO driver ↔ provider / 工具（IN_PROGRESS）

模型侧已选择 genai adapter（[ADR-0003](decisions/0003-rust-genai-model-access.md)），MCP 协议侧已选官方 rmcp（[ADR-0004](decisions/0004-model-catalog-and-mcp.md)）。genai 的单工具本地 Ollama 闭环已验，见 [M2 验收](evidence/native-m2.md)。

核心发出 typed intent，adapter 执行并返回 typed receipt。规范表示保留 call ID、参数、
原始结果、usage、原生 provider extension 与错误分类。provider 原生数据可按显式 extension
策略 OPEN；决定执行/重试/审批的状态为 CLOSED/VERSIONED，不把未知状态解释成成功。

审批绑定最终参数、资源、operation 与有效 policy revision；durable intent/approval 待办在暴露等待前提交，
批准决定记录并复验后才派发。改变实际动作须重新校验和按需审批；ephemeral 待办不承诺重启恢复。
无交互入口明确支持预授权、拒绝还是等待，不向不存在的 stdin 等回答。外部调用方不能伪造内部 receipt。
AC-015（部分验收）：首个原生工具的两次模型请求和 UTF-8 参数往返已验。
待验包括 Unicode 分块与内容保真、真实 adapter 的 executor/线程要求、
保留输出上限后的持续 drain、取消/close/reap/join；分别报告 future 大小、实际执行栈和 debug/release。

AC-005（部分验收）：严格 Ollama HTTP fixture 核对工具提案、参数冻结、审批、取消和请求失败。一个真实 Ollama 模型完成两次请求的工具往返。
待验范围包括流式中断、工具并行/顺序和发送后未知结果的对账。

AC-102（VERIFIED，离线，H02）：模型 HTTP 交换在读取阶段受线上字节硬限额约束。genai 0.7.6 的非流式
路径用 `Response::text()` 整体读取，reqwest 也没有可挂的读取钩子，因此每次请求经过一个私有回环中继：
单连接、请求 1 MiB、响应 256 KiB + 16 KiB 头部/分块余量，关闭全部自动解压；即将越限时不转发该块，
先记录原因再关闭两端，成功与失败路径都检查，
报告与解码后检查相同的 `Ollama response exceeds the byte limit`。连接池关闭，每次交换独立连接；
中继随请求 future 释放，取消可达；不重试。无尽分块响应在首轮不进入审批、在续轮保留已有 Tool 回执，
见 [H02 记录](evidence/native-h02.md)。时间上限仍是 reqwest 整体 90 s；慢速滴流在此之前不会被提前切断。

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

## BC-007：Context compiler / compact ↔ Journal 与模型视图（M3 离线已验证）

原始证据、运行 obligations、模型 view、Memory、展示投影分别持有身份。Trim 按合法 exchange/依赖边界选后缀，
成本可证明单调时才二分，最后检查完整请求；不请求模型。Summary 是显式 Model Effect，绑定实际送入的
source IDs/range、revision、config、generation、原文引用和 usage。保留旧摘要覆盖关系。

第一版严格 revision/CAS 安装；冲突、取消或过期产物不得覆盖有效 view。安装同步更新 cursor、baseline、
配置重注入状态；原文回取权限和 retention 需真实可用。原文与完成事实不因压缩删除或改写。
M3 的输入是单个完整原始历史快照和固定开销，由内存借用确保 view 与原文同寿命。
输出携带保留消息、实际估算、归档标记和只读 source ID 回查；两个视图可以共用原文。
AC-101（VERIFIED，原生线原编号 AC-053）：以固定 Unchain trim 生成的视图、估算、归档 ID 和回查页做精确对照。

AC-103（VERIFIED，离线，H17）：原生 Ollama run 以 canonical 转写为唯一来源，每次模型请求前用 `trim` 按
provider 窗口（输出保留 = `num_predict` 256，余量按 Unchain 默认）规划视图，再按封闭形状集转为 genai 消息；
工具定义作为固定开销计入首轮。放不下当前轮时请求前失败；续轮放不下时在审批前失败，工具不执行。
run 返回完整未裁剪转写（含已结算的工具往返），`run_turn` 接续它；历史须每个调用恰有一个后续结果。
genai 0.7.6 的 Ollama adapter 不发送 `num_ctx`，`extra_body` 亦被忽略，因此窗口只能由服务端 Modelfile
保证：Host 启动时经 `/api/show` 要求唯一且相等的 `num_ctx`，且模型 `*.context_length` 存在、均为正整数、
不小于声明窗口；任一项缺失或无法解析都拒绝启动。新工具调用的 ID 若与历史重复，在审批前拒绝，
保证返回的转写总能被下一次 `run_turn` 接纳。
估算仍是 Unchain P0 字符/字节规则，不是 tokenizer；与 provider `prompt_eval_count` 的校准留待真实模型窗口。
见 [H17 记录](evidence/native-h17.md)。
另验跨轮并行调用、未结算调用、无合法切点、错误引用、派生输入和 Unicode 分页。
见 [M3 验收](evidence/native-m3.md)。

BC-047 / SEQ-043 / AC-104（H18，haoxiang-xu/PuPu#511；编号与 Host 线共用账本，H08-B0 占用 BC-046 / SEQ-042 / AC-066）：
`context_archive_read` 作为只读 Tool 进入原生模型/工具循环。只有 Trim 为当前请求产生归档时才提供，
参数封闭（`archive_id` 仅枚举当前归档、`source_id`、`offset`、`limit` 1–4096 字符）。每次查找经共用
`Execution` 提交：模型只对当前快照的归档资源获 `Allow`，换视图即 `replace_policy`，旧归档失效。
SEQ-043：规划（无归档时不提供读取 Tool，有归档时把其定义计入固定开销后重规划；只有“当前转写 + 一次最坏情况的读取往返 + SHA-256 占位”仍放得下时才提供读取 Tool，否则本次只提供 `sha256_text`，且视图里归档标记的 `read_tool` 改为 null；最坏往返是 512 字节纯文本、256 字节调用 ID、512 字节参数的读取提案加最长的拒绝结果）→ 实际读取提案（连同它可能得到的最长拒绝）用预算所用的同一估算器与最坏往返逐项比较（`openbox_context::cost_within`：消息数、字符数、序列化字节数、媒体），超出即以 `ModelOutput` 失败、不进转写；写入前再检查“当前转写 + 该提案 + 最长拒绝”（以及成功页）仍能被下一次 `run_turn` 接纳（大小、调用配对、`trim` 接受的规范来源，例如正文不能以归档标记开头），否则以 `ModelOutput` 拒绝，因此上限与预算不会按不同口径计量，引号、控制字符或多字节文字转义后的膨胀都计入→ 请求 → 读取调用 →
重复 ID 检查 → 提交并认领 → 从拥有的快照确定性重建归档并分页 → 若已取消，按 Stopped 结算为 Cancelled
并丢弃迟到结果，run 以 Cancelled 结束且转写不含该调用 → 成功页先试规划“下一次请求 + 必需的 SHA-256 往返占位（256 字节参数、64 位摘要）”，放不下则改为 `page_too_large` 拒绝（拒绝本身已由下一条预留覆盖）→ 成功页或拒绝码作为配对结果写入转写（页中 `message` 恒为 null，保留 v1 键但不重复整条消息）→
再规划。每次 run 最多 4 次读取；之后仍须提出一个 `sha256_text` 调用（既有审批门不变）。
拒绝码：`invalid_arguments`、`archive_out_of_scope`（本 run 从未发放，含其他 run 的归档）、
`archive_expired`（本 run 发放过但已被替换）、`source_out_of_scope`、`invalid_page`、`page_too_large`（该页会让后续请求超出窗口）、`call_id_conflict`、`archive_unavailable`（重建的归档与授权的不一致，trim 确定时不会发生）。SHA-256 占位是一条策略余量而非上界：更大的 SHA-256 提案仍在审批前试规划，放不下即以 `Context` 失败，不会执行。run 之间的隔离来自每个 run 新建的 `Execution`，`run_scope` 字符串只是该 Execution 内的调用命名空间。
AC-104（离线脚本模型）：脚本模型从实际请求的归档标记取 ID，调用真实 Tool 取回被裁掉的首条消息，
从配对结果中读出暗号并哈希，最终答案等于该暗号的 SHA-256；错 source、越界分页、他人归档三次拒绝后
可纠正并完成；超过 4 次读取失败且已结算的读取仍配对保留；无归档时不提供且调用即失败、零审批；
上一 run 的归档在下一 run 被拒；读取提案后取消不写入调用或迟到结果。验收后补：合法读取不再因预算让 run 失败（8192 窗口 4 次、4096 窗口 4 次整页读取都完成任务，4096 时出现 `page_too_large` 后改小页继续）；请求估算等于“视图 + 两个 Tool 定义”；同一 run 内被替换的归档报 `archive_expired`；取消的查找恰好留一条记录（`settle_read` 单元测试）。第二轮后补：读取 Tool 只在最坏情况读取往返仍放得下时提供，验收给出的 4 组输入（3629/3666 ASCII、3111/4406 汉字，减半重试）都完成任务；3 种内容 × 3000–9993（步长 37）× 1 或 4 次读取的扫描全部完成（`m1b_no_read_sequence_exceeds_the_window`，CI 中以 `--ignored` 运行）。第三轮后补：读取提案按估算器口径比较（M1c），2 种归档内容 × 4 种填满上限的提案字符（`a`、`"`、U+0001、汉字）× 190 个窗口的扫描无一以预算错误结束（`m1c_escaped_read_proposals_never_exceed_the_window`）。第四轮后补：会让转写无法接续的读取提案（正文以归档标记开头）被拒绝且转写不变，下一轮照常接续。`scripts/archive_mutation_check.py` 的 19 个单点变异全部被测试抓住，CI 中单独运行；证据见 `docs/evidence/native-h18.md`。不声称持久归档、Summary、Memory
或真实模型保真度。

AC-010（NOT_RUN）：至少三轮压缩夹新证据、用户改口、失败工具及重启；验证工具配对、native metadata、
未完成事项、原文回取、实际任务产物和模型请求/费用。单独核取消后迟到摘要、双 writer、模型/config 变更。

## BC-008：能力提案 ↔ 共同准入/结算核心（IN_PROGRESS）

普通 Callable 拥有 Invocation，不强制创建 Run/Context。phase Observer 只取得 owned snapshot 与受限 handles，
提出允许的 delta/effect；不能直接改 RunState、批准自己或伪造 receipt。phase/base revision/generation、
参数与权限校验后才接纳；持久屏障由核心拥有。外部 I/O 和递归 dispatch 不在控制锁内执行。

AC-011（[本地已验证，Host 待验](evidence/native-cp41.md#m1-本地验收)）：同一确定性能力分别由普通 Tool、Observer/策略触发，授权、审批、outcome 与关联规则一致，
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

## BC-012：OpenTUI / headless ↔ Rust Box Host（部分验收）

选型见 ADR-0005，细节见 [tui-integration.md](tui-integration.md)。首个探针拟用仅 loopback 的有界 HTTP JSON
命令 + fetch SSE；独立鉴权、major/minor 与 capabilities、host epoch、session/generation、operation key、
intent hash、approval revision 与 cursor 分层。UI 无权直接执行效果/授予权限；日志与终端/协议分别走独立通道。
多客户端读投影，修改操作验控制权限；断线/detach 不隐式 cancel，stop Host/Box 是独立命令。
首版只承诺同 epoch/保留窗口内的内存查询；重启/过期明确 ResumeUnavailable，不承诺磁盘恢复。

M2 已实现单终端单次运行的本地合同。前端通过私有子进程管道取得 v1、loopback 端口、bearer 和 run ID。
`POST /v1/control` 接纳固定 schema 的 start/respond/cancel，`GET /v1/events` 发送带 revision 的完整 SSE
快照。审批只对当前 run 的一次性 approval ID 生效。命令是否接纳和运行终态分别报告。
见 [M2 的 schema 与测试记录](evidence/native-m2-tui.md)。

AC-019（部分验收，M2）：T01–T08，经实际 Bun/OpenTUI 前端 + Rust 产物 + 本地传输，覆盖 headless 同义结果、
allow/deny、并发工具、重复/冲突 key、审批过期/越权、忙时取消、断线按原操作查询、epoch/gap、队列限额、
终端注入与 PTY 清理。记录版本/摘要/OS，不用前端 mock 或截图替代后端效果证据。

## BC-013：未来规范会话接口 ↔ 原生/外部 Harness adapter（DESIGN_PENDING）

普通 UI 会话、Box 生命周期、MCP Tool 与 ACP/原生协议分别协商。外部 harness 拥有自己的 loop、provider、
MCP 与压缩；原生 genai/models.dev/rmcp 不自动注入外部。规范与原生 ID/配置/状态映射可追溯，
capability unavailable/Unknown 显式返回；没有可靠事件时不能从文本制造 receipt 或审批已拦截的保证。
真实效果控制只能承诺已验证的 mediation/执行后端约束；需要而不支持的权限/审批能力必须拒绝。

AC-020（NOT_RUN）：至少一个真实固定版本 ACP 或 Codex app-server producer/adapter/consumer 配对，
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

AC-022（NOT_RUN）：实际 backend/OS/arch/产物组合验证声明的文件/挂载、网络、进程树、资源与凭据限制，
含失败启动、取消、强杀、超时和清理后残留。报告未覆盖机制；未经过这些验证不能启用相应隔离承诺。

AC-023（NOT_RUN，BC-010/012/013）：同一长输出/慢 UI 情况下控制命令仍可达，snapshot/cursor 补齐不丢
关键事实；超保留窗口/host 重启显式失败，Unknown 不盲重发；原始工具/evidence 与规范投影可对应，
终端清洗/截断不改原文。外部不提供信息时 Unknown/unavailable，不伪造零 usage 或统一终态。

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
- **SEQ-005 / 本地已验证，Host 待验 / AC-011、015：** 普通调用 → Invocation → 最终 intent 校验/审批 →
  按 profile 留账 → supervised dispatch（纯结果可跳过外部 IO）→ receipt → 结算原 call ID；不创建 Agent Run。
- **SEQ-006 / 将来 / AC-012：** 父 Invocation/delegation+WaitSet → 独立 child → 父 Waiting/yield slot →
  状态+cursor 等待 → child receipt → 原父调用一次结算；取消和重复恢复有独立负例。
- **SEQ-007 / 本地 Trim 已验证 / AC-010、053：** 固定 revision/范围 → 编译预算 → Trim 或 Summary effect →
  候选产物 → generation/config/revision/CAS 复核 → 原子安装 view+cursor+baseline；失败保留原有效状态。
- **SEQ-008 / 将来 / AC-011、013：** phase snapshot → Observer proposal → gate → reducer/效果；
  已提交事实 → 只读投影 → TUI/telemetry。用户操作另经命令准入，不从观察流回写。
- **SEQ-009 / 本地单工具闭环已验 / AC-017、018、005：** 固定目录快照 → 按 host/config 解析并验 adapter 支持 →
  编译预算/冻结模型 intent → genai → 工具提案 → 核心校验/冻结 intent 并按 profile 留账 → 审批与派发前复验 → 本地或 rmcp driver →
  关联 receipt/结算 → 下一轮模型 view。普通 MCP Invoke 从准入进入 SEQ-005，不额外调用 genai。

- **SEQ-010 / M2 单次交互已验 / AC-019、023：** 协商/授权 → 开 session → 按 key 接纳 operation → snapshot/cursor +
  增量投影 → 操作指定审批或 cancel → receipt/typed outcome；断线后同 epoch 查询原操作并补状态，
  不因响应丢失重做。epoch/保留失效明确 ResumeUnavailable，外部效果未决保持 Unknown。
- **SEQ-011 / 将来 / AC-020：** 固定 harness/adapter/协议 → 协商有效能力 → 规范输入映射原生身份 →
  原生事件/交互 → adapter 验证并关联投影 → 原生完成/错误/未决结果；无工具审批/恢复能力不伪装支持。
- **SEQ-012 / 将来 / AC-021、022：** 固定 BoxTemplate → 校验产物/环境/权限 → 核 requested/effective 隔离 →
  装配实例并按范围注入凭据 → 启动/握手 → Ready → 操作 → 显式 stop/监督清理 → 结算或标记未决 →
  按保留策略移交证据；缺必要保证即拒绝，不偷偷 host-process 降级。

M0 的磁盘重启/远程部署为 N/A（实验状态按定义只在内存）；未来生产恢复、跨语言桥接、
原生 provider、PuPu 正常/graph/subagent 与打包产物测试全部是 NOT_RUN，不属于 N/A。
