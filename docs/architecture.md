# Callable / Observer，共享执行语义

本页是 **目标设计草图**。Python 已有能力见 [盘点](core-inventory.md)；Rust 当前只有 M0 本地场景实验台。
图中的生产模块、真实监听、Provider、存储和桥接均待逐项实现，不代表现在已可用。

用户确认的“被动”是 **作为 Tool 被 Agent 调用**。普通 `Tool.invoke()` 执行能力并返回结果，
不必启动子 Agent；`Agent.as_tool()` 才是把 Agent 委派包装成 Tool 的情况。
“主动”是观察并按策略响应，包括运行阶段 Hook；外部监听作为后续 adapter，负责事件准入与触发。
Hook 在已有执行中参与，不是每次通知都新开一轮 Agent，也不是每次都请求模型。

目标设计称它们为 **Callable / Observer**。Python 当前 `ActiveCapability`（invoke）和
`PassiveCapability`/`RuntimeHook`（阶段观察）采用相反的命名视角，见[源码盘点](core-inventory.md)。
SDK/Python/Protobuf 是独立接入方式；迁移不直接改动 Python 的这些公共名称。

![目标架构总图：生产模块待逐项实现，当前为 M0 实验台](architecture.svg)

[打开大尺寸矢量总图](architecture.svg) · [完整数据流矢量图](architecture-detail.svg)

下面展开实际数据流。总图按职责摆放，详细图保留模型视图、回执、持久化和观察流之间的连接。

```mermaid
flowchart TB
  subgraph capability[能力双模式：调用与观察]
    direction LR
    caller[Agent 发出工具调用：参数 / call ID]
    callable[被动 Callable：Tool.invoke]
    phase[运行阶段：before_model / on_tool_call 等]
    observer[主动 Observer：运行阶段 Hook 响应]
    capcontext[受限能力上下文 / scope / 资源]
    outcome[规范化能力结果：value / delta]
    caller --> callable --> capcontext
    phase --> observer --> capcontext
    capcontext --> outcome
  end
  subgraph entry[运行入口与外部事件：独立于能力模式]
    host[宿主 / TUI / 未来 Python 接入]
    source[主动入口：文件 / 时间 / 外部事件]
    listener[未来 Listener adapters：接收与重连]
    inbox[输入 inbox：身份 / 游标 / 去重 / 有界排队]
    source --> listener --> inbox
  end
  subgraph orchestration[编排层：按需创建或恢复运行]
    request[规范化 RunRequest / ResumeRequest]
    policy[触发过滤 / 权限 / 预算 / 是否值得打扰]
    assembly[Agent 定义 / 工具目录 / 模块装配]
    owner[运行所有权 / 并发额度 / 取消]
    host --> request
    inbox --> policy --> request
    request --> assembly --> owner
  end
  subgraph execution[领域核心：状态与下一步决定]
    state[RunState / 身份 / 待办 / 等待状态]
    reducer[状态机：输入 + 状态 → 决定与 effects]
    hook[有序 Hook phases / 保留持久屏障]
    intent[Effect intent：模型 / 工具 / 等待 / 提交]
    result[终态 / 暂停 / 继续 / 失败]
    apply[校验与应用 delta / 权限 / 持久屏障]
    owner --> state --> reducer
    reducer --> hook --> phase
    outcome --> apply --> reducer
    reducer --> intent
    reducer --> result
  end
  subgraph context[上下文与证据]
    journal[原始 Journal：消息 / 调用 / 结果 / 来源]
    compiler[Context compiler：pin / 预算 / 合法工具边界]
    trim[Trim：确定性后缀裁剪]
    summary[Summary：可选额外模型请求]
    archive[完整原文归档 / 分页回查]
    projection[本轮模型视图 / 编译证明]
    journal --> compiler
    compiler --> trim --> projection
    compiler --> summary --> projection
    trim --> archive
    summary --> archive
    archive --> compiler
  end
  subgraph effects[效果执行：adapter 层]
    driver[IO driver / 请求生命周期 / 可观察事件]
    model[ModelAdapter：原生工具协议 / 流式结果 / usage]
    retry[重试分类 / 取消 / 不确定结果处理]
    tools[Tool registry / schema / 分派]
    approve[审批：请求 / 响应 / 冻结意图]
    toolio[工具 IO：本地 / MCP / 子 Agent / Job]
    receipt[Effect receipt：原始结果 / 因果链接]
    intent --> driver
    projection --> model
    driver --> model
    model <--> retry
    driver --> tools --> approve --> callable
    callable --> toolio --> receipt
    toolio --> outcome
    model --> receipt
    receipt --> reducer
    receipt --> journal
  end
  subgraph durability[持久化与长寿状态]
    store[事务 / CAS / lease / generation / migrations]
    pending[交互待办 / 收据 / durable resume]
    jobs[后台 Job / worker / 日志 cursor / outcome unknown]
    memory[Memory：session / 长期事实 / 来源 / 治理]
    vectors[可选向量 adapter]
    checkpoint[Checkpoint：状态与已提交效果]
    journal --> store
    reducer --> checkpoint --> store
    approve <--> pending
    pending --> store
    toolio --> jobs --> store
    memory --> vectors
    memory --> compiler
    receipt --> memory
  end
  subgraph extensions[组合能力与资源]
    skills[Skills / toolkit manifests / 延迟发现]
    workflow[工作流 / branch / graph step]
    children[Subagent：父子身份 / 传播 / 取消]
    delegate[Agent.as_tool：委派子 Agent 的特殊 Tool]
    persona[Character / Policies]
    workspace[Workspace / pin / 附件 / 产物]
    skills --> assembly
    workflow --> request
    children --> request
    callable -.仅 Agent 委派工具.-> delegate --> children
    persona --> policy
    workspace --> compiler
    toolio --> workspace
  end
  subgraph observation[观察与验证：不拥有执行状态]
    events[只读事件流 / usage / 关联 ID / 错误]
    tui[TUI：逐步执行 / 审批 / 证据 / 恢复观察]
    conformance[Headless / Python-Rust 对照 / 故障注入]
    driver --> events
    reducer --> events
    result --> events
    events --> tui
    conformance --> request
    events --> conformance
    tui -.同一命令接口.-> request
  end
  bridge[未来桥接 adapter：Protobuf framing 或 gRPC / PyO3 待评估]
  host -.-> bridge -.-> request
  sandbox[以后设计：进程 / WASI / 容器 / OS sandbox]
  toolio -.安全执行边界待定.-> sandbox

```

详细图独立源文件：[architecture.mmd](architecture.mmd)，已用 Mermaid CLI 12.0.0 解析并导出。
总图是可编辑 SVG；详细图由 Mermaid source 生成，二者是职责视图与数据流视图。

## 模块接口先于进程划分

能力接口需明确“工具调用或阶段通知 → 受限上下文 → value/delta → 校验与回执”；
Agent 运行接口另提供提交、推进/恢复、观察和取消，具体类型在首个真实 slice 后定。
普通能力调用不强制经过模型循环。模型调用、工具 IO、存储、时钟和监听源作为 adapter 注入。TUI 与 Python bridge 都是调用方，
领域核心不依赖终端、Protobuf、Flask 或某家模型 SDK 的类型。

先在同进程 Rust 中验证这些接口，不预先拆成几十个空 crate。出现真实独立 adapter 和
交付需要时，再划分编译/分发单元；不把目录数量当作架构完成度。

## 进程与状态不能混在一起

一次模型请求、一个 Agent 运行、一个后台进程、一个长期监听订阅、一个持久任务，寿命不同。
“监听存活”不表示“模型一直生成”；“任务可恢复”也不表示“关机期间本地文件事件不会丢”。
主动模式需要明确 inbox 能否持久化、如何补齐游标和何时通知用户，不能只连一个 watcher 就宣称完成。

状态写入者发出 effect intent，IO adapter 返回 receipt；中断发生在发送后、收据持久化前时，
必须表达不确定结果。内存安全不解决外部副作用幂等性，不能靠自动 retry 掩盖。

## TUI 的位置

当前 M0 是实验台本身的场景测试。未来真实 Rust 模块逐个接入相同界面，
逐步替换脚本化输入源、模型和工具。Headless 测试应继续调用同一个模块接口，
不能为 TUI 另写一份运行循环。协议桥接稍后再测，TUI 通过不等于桥接通过。
