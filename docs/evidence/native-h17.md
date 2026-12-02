# H17 Context 接入原生模型主链

2026-12-02，Linux x86_64 云端容器（非用户机器），离线 fixture，无模型请求。
基线 `b7ff440`（含 H02），分支 `codex/openbox-h17-context`。合同见 contracts.md 的 BC-007 / AC-103。

## 接手时的状态

M3 的 `openbox-context`（预算、估算、Trim、原文回查）已有固定 Unchain 对照，但没有任何调用方。
原生 run 只接收一个 prompt，没有历史，因此即使接上 Trim 也永远不会触发。

## 做法

- **唯一来源是 canonical 转写**（OpenAI-chat 形状：user / assistant + tool_calls / tool）。
  `run` 等于空历史的 `run_turn`；`RunReport.transcript` 返回完整、未裁剪的转写，
  已结算的工具往返在续轮失败时也保留，调用方可从确定的部分继续。
- **每次请求前规划**：`trim(transcript, available_input_tokens, 工具定义开销)`，视图经封闭形状集
  转为 genai 消息；任何未知形状、空内容或多余字段在发送前失败，不丢弃、不猜测。
  预算为 `resolve_context_budget(num_ctx, 输出保留 256, 默认余量)`。
- **续轮预检**：模型提出工具调用后、审批前，先用固定长度摘要占位规划续轮；放不下则拒绝，
  不会出现“执行了却交不回模型”。
- **历史校验**：每个调用恰有一个后续结果、无重复 ID、只含支持的形状，且序列化后不超过 512 KiB。
- **窗口核对**：genai 0.7.6 的 Ollama adapter 不发送 `num_ctx`，也忽略 `extra_body`（0.7.6 为
  crates.io 最新版）。Ollama 超窗时静默丢弃最早的 token，服务端默认窗口不可观测。
  因此 `verify_context_window` 经有界中继调用 `/api/show`，要求 Modelfile 中恰有一个等于声明值的
  `num_ctx`，且不超过模型 `*.context_length`。Host 新增必填参数 `<num_ctx>`，核对失败即退出。
- **空闲超时（H02 补充）**：响应首字节后 10 s 无数据即断开，报 `Ollama response stalled`。
  首字节之前仍只受 90 s 总超时约束，因为 Ollama 非流式要等生成结束才开始发送。

## 结果

| 用例 | 结果 |
| --- | --- |
| 原有 `approval_gates…` 精确线上请求断言 | 不改即通过：canonical → genai 的两次请求与改前逐字节一致 |
| 两次 run 接续 | 第二次首个请求原样携带上一轮 user / tool_call / tool / answer，转写 8 条 |
| 8 个旧往返（约 8k token）+ 新任务，窗口 8192 | 两次请求都带归档标记，估算 ≤ 7424 可用 token，工具结果都紧跟其调用；返回的转写未被裁剪 |
| prompt 放不下（窗口 1200） | `Context` 错误，0 次请求 |
| 续轮放不下 | `Context` 错误，1 次请求，审批与工具都未发生 |
| 悬空调用 / 外来形状 / 重复 ID 的历史 | `InvalidHistory`，0 次请求 |
| 续轮请求失败 | 转写保留已完成的工具往返 |
| `/api/show` 六种情形 | 只有唯一且相等、未超过模型长度的 `num_ctx` 通过 |
| 首字节后停顿 | 约 10 s 后报 stalled，上游连接被关闭，未进入审批 |

### 独立验收（a19be1f）两项 P2 的修正

| 发现 | 修正 | 回归（在 a19be1f 源码上失败） |
| --- | --- | --- |
| F1 新调用复用历史 ID，本轮成功但返回的转写下轮被拒 | 审批前用完整转写检查 `settled`，重复 ID 报 `ModelOutput` | c1 完成后下一轮再给 c1：审批不可达、工具未执行、转写不变；另有不同 ID 的三轮控制，每次返回的转写都被重新接纳 |
| F2 模型上限缺失或非法时窗口核对放行 | `*.context_length` 必须存在且全为正整数，否则 `ContextWindow` | 缺 `model_info`、非对象、空对象、无该键、字符串、负数、小数、0、混入 null 共 9 例拒绝；上限恰等于窗口的控制通过 |

Host 手工核对：`/api/show` 只有 `num_ctx 8192` 而无 `model_info` 时以
`ContextWindow("the model context length is missing")` 退出，不输出 bootstrap。

已知取舍：重复 ID 选择拒绝而不是改写为内部 ID。若某 provider 每轮都返回固定 ID，
多轮会在第二次工具调用时失败；届时再设计带 turn 域的内部身份并保留原生 ID 映射。

`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、
`cargo test --workspace --locked` 全部通过，工作区 57 项测试。

OpenTUI 离线 PTY 全部七条路径（allow、deny、pending、inflight、wire、long approval、oversized）
在容器内以真实 Bun 1.3 + OpenTUI 前端与 Rust Host 复跑通过；fixture 新增 `/api/show`。
另手工核对 Host：声明 8192 时启动成功，声明 4096 时以
`ContextWindow("the model num_ctx differs from the declared window")` 退出，不输出 bootstrap。

## 剩余限制

- 估算仍是 Unchain P0 字符/字节规则，未与真实 tokenizer 或 `prompt_eval_count` 校准。
- 归档标记提到的 `context_archive_read` 工具尚未提供给模型（H18）。
- Host 与 OpenTUI 仍是单次运行；多轮会话的 UI/Host 接入未做。
- 没有在真实 Ollama 上验证 Modelfile `num_ctx` 的优先级，这需要你另行批准模型资源。
- 根本解法是让 genai 的 Ollama adapter 支持 `num_ctx`/`extra_body`（向上游提 PR 需你同意）。
