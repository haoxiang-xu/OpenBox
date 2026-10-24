# 接口、边界与行为对照

本轮没有改动 Python/PuPu 的 producer 或 consumer。以下区分 M0 已实现接口和后续设计合同。
Python 与 Rust 的持久化、provider wire、Protobuf 尚未做兼容性承诺。

## BC-001：实验台 → 本地场景驱动器（M0 已实现）

- Producer：终端按键或 headless 测试；consumer：同一 `App`。
- CLOSED 输入：场景选择、step、approve/deny、reset、quit。状态为 Ready/Running/
  AwaitingApproval/Completed/Denied。未知按键无动作；当前没有 JSON/wire 解析。
- 输出：只读 trace、状态与模拟写计数。没有外部副作用、磁盘状态或模型请求。
- 身份：fixture 内固定 run/call/source ID，仅用于查看因果关系，不是安全或持久身份。
- AC-001/002：Agent Tool 调用和 Observer Hook 两种 fixture 达到同一审批点；提前 approve 无效；deny 后不能通过迟到 approve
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

核心发出 typed intent，adapter 执行并返回 typed receipt。规范表示保留 call ID、参数、
原始结果、usage、原生 provider extension 与错误分类。provider 原生数据可按显式 extension
策略 OPEN；决定执行/重试/审批的状态为 CLOSED/VERSIONED，不把未知状态解释成成功。

AC-005（NOT_RUN）：真实 provider wire、流式中断、工具并行/顺序、审批意图冻结、取消与
发送后未知结果。先用严格 fixture 验证，再用真实模型验证需要模型参与的路径。

## BC-004：未来运行状态 ↔ Journal / Store（DESIGN_PENDING）

持久表示需要版本、generation/attempt/operation/receipt 身份、序列、事务/CAS/lease 规则和
来源摘要。是否复用 Python DB 格式必须单独决定；未决定前只能使用独立命名空间。
Rust 与 Python JSON/Protobuf 编码不同，不能直接假设哈希或 round-trip 等价。

AC-006（NOT_RUN）：崩溃在 effect 前、发送后、receipt 写前/后、checkpoint 前/后；
冷重启、重复响应、外来回执、删除/重建存储、回退与迁移。任意远程效果不能泛称 exactly-once。

## BC-005：未来 Listener → Inbox → 核心（DESIGN_PENDING）

Producer 为各 listener adapter；consumer 为统一输入准入/排队层和执行核心。
规范表示需要 source identity、event ID/dedupe key、观测/发生时间、游标及负载来源。
VERSIONED 事件 envelope；负载 OPEN 与否按来源定义。重连、背压、丢事件、去重冲突和
触发预算必须可见。模型判断不获得新的工具权限。

AC-007（NOT_RUN）：同一事件重复/乱序、离线游标补齐、不可补齐本地事件、队列满、
订阅撤销与取消。不以模拟按键证明真实 watcher，也不承诺关机期间零丢失。

## BC-006：未来 Callable / Observer → 能力结果（DESIGN_PENDING）

Callable 从 Agent 工具分派取得参数和调用身份；Observer 从运行阶段或外部事件取得观察上下文。
具体参数 schema、允许的 delta 和 phase 需在 M1 固定 Python 样例后定义。二者共用受控结果处理，
不让 Hook 直接绕过审批或持久屏障。观察回调不隐式新建一次 Agent.run；普通 Tool.invoke 也不要求
子 Agent。Agent.as_tool 的子运行单独保留父子身份、状态、continuation 与交互请求。

AC-009（NOT_RUN）：分别对照 Python Tool.invoke、RuntimeHook、Agent.as_tool；覆盖调用与回执关联、
合法/非法参数、无模型的普通工具、phase 顺序、delta 应用、子运行完成/等待/失败与取消传播。
目前 Rust 仅有 BC-001 的 scripted 场景，不以它代替真实 conformance。

## 状态序列

- **SEQ-001 / M0 / AC-001–003、008：** Ready → Running → AwaitingApproval → allow →
  模拟回执 → Completed；或 deny → Denied，模拟写为零。重复 step / 迟到 approve 不改变终态。
  reset 是创建全新实验场景，不是 durable resume。
- **SEQ-002 / 将来 / AC-005–006：** 发出 effect → 外部可能执行 → receipt → 持久提交 →
  restart/replay。不确定发送结果保留 UNKNOWN，必须查询或人工/adapter 特定协调，不能盲重发。
- **SEQ-003 / 将来 / AC-007：** 接收事件 → 保存/去重 → 决策 → 创建或恢复执行 → 提交游标。
  中途崩溃、重连、重复输入和订阅撤销分别验证。
- **SEQ-004 / 将来 / AC-009：** Agent Tool 调用或运行阶段通知 → 构造能力上下文 →
  能力结果/value/delta → 合法性与权限检查 → 应用/持久化 → 关联回执；Agent.as_tool 再进入子运行序列。

M0 的磁盘重启/远程部署为 N/A（实验状态按定义只在内存）；未来生产恢复、跨语言桥接、
原生 provider、PuPu 正常/graph/subagent 与打包产物测试全部是 NOT_RUN，不属于 N/A。
