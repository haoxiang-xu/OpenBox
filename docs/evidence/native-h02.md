# H02 模型读取阶段的字节硬限额

2026-12-02，Linux x86_64 云端容器（非用户机器），离线 fixture，无模型请求。
基线 `a1b5c7d`，分支 `codex/openbox-h00-h02`。合同见 contracts.md 的 BC-003 / AC-102。

## 问题

genai 0.7.6 `WebResponse::from_reqwest_response` 对非流式响应调用 `res.text()`，失败状态码的
错误体同样整体读取。原有 256 KiB 检查发生在 genai 解码之后，挡不住读取本身。reqwest 0.13 的
`connector_layer` 只能替换连接建立，`Conn` 为 sealed 类型，无法包裹读写。

## 做法

`crates/openbox-native/src/transport.rs`：每次模型请求临时绑定一个回环临时端口，只接受一个
回环对端连接，转发到配置的 Ollama 端点。两方向分别计数线上字节，下一块会越限时丢弃该块并
关闭两端。genai 通过 `ServiceTarget` 指向该中继；reqwest 关闭连接池。中继任务在 `Relay`
释放时 abort，请求结束、失败或取消都会释放。没有 fork 或 vendor 依赖。

| 限额 | 值 |
| --- | --- |
| 响应线上字节 | 256 KiB + 16 KiB（状态行、头部、分块帧） |
| 请求线上字节 | 64 KiB |
| 时间 | 沿用 reqwest 整体 90 s、连接 3 s |

## 结果

新增 `tests/wire_limits.rs`（原始 HTTP/1.1 fixture，可发送永不结束的分块 JSON）与
`transport` 单元测试。同一 fixture 下改前/改后对照（`endless_first_turn…`，fixture 自保上限 512 MiB）：

| 版本 | 结果 | fixture 实际送出 | 测试进程最大 RSS |
| --- | --- | --- | --- |
| a1b5c7d | `model request failed`，读完全部 512 MiB 才失败 | 536,870,978 B | 528 MiB |
| H02 | `Ollama response exceeds the byte limit` | 3,866,690 B 后对端关闭 | 107 MiB |

送出量大于 272 KiB 的部分停在内核套接字缓冲区，由 OS 限定，未进入进程。

- 首轮无尽响应：不进入审批，`model_requests = 1`，无 Tool 记录。
- 续轮无尽响应：保留首轮 Completed 回执与摘要，`model_requests = 2`，没有第三次连接。
- 无尽响应传输中取消：5 s 内返回 Cancelled 或越限失败，均不进入审批，fixture 观察到断开。
- 原有 7 项 Ollama 往返测试不改即通过，包括解码后超限的两个负例。

`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、
`cargo test --workspace --locked` 全部通过，工作区共 40 项测试。

## 剩余限制

- 慢速滴流只受 90 s 整体超时约束，没有空闲/首字节超时。
- 中继只适用当前明文回环 Ollama；远端 TLS provider 需另行设计（例如按域名 resolve 到中继）。
- 同机其他进程若抢先连上临时端口，本次请求会失败（拒绝服务），不能注入响应以外的身份。
- 未在真实 Ollama 与 OpenTUI 上复跑。按项目规则，这需要用户另行批准模型资源。
