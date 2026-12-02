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
关闭两端。超限原因在释放任何套接字之前写入，因此 genai 看到连接结束时原因已可读；
成功与失败两条路径都检查它。genai 通过 `ServiceTarget` 指向该中继；reqwest 关闭连接池，
并关闭全部自动解压（gzip/brotli/deflate/zstd；genai 会打开 reqwest 的 gzip feature），
保证 genai 读到的字节就是中继计过的字节。`Relay` 释放时调用 `JoinHandle::abort`，
套接字在运行时下一次轮询该任务时关闭，不在 `drop` 内同步完成。没有 fork 或 vendor 依赖。

| 限额 | 值 |
| --- | --- |
| 响应线上字节 | 256 KiB + 16 KiB（状态行、头部、分块帧） |
| 请求线上字节 | 1 MiB（续轮含转义后的 prompt、已过响应预算的工具调用和回执；编译期断言） |
| 时间 | 沿用 reqwest 整体 90 s、连接 3 s |

## 结果

新增 `tests/wire_limits.rs`（原始 HTTP/1.1 fixture，可发送永不结束的分块 JSON）与
`transport` 单元测试。同一 fixture 下改前/改后对照（`endless_first_turn…`，fixture 自保上限 512 MiB）：

| 版本 | 结果 | fixture 实际送出 | 测试进程最大 RSS |
| --- | --- | --- | --- |
| a1b5c7d | `model request failed`，读完全部 512 MiB 才失败 | 536,870,978 B | 528 MiB |
| H02 | `Ollama response exceeds the byte limit` | 3,866,690 B 后对端关闭 | 107 MiB |

送出量大于 272 KiB 的部分停在内核套接字缓冲区，由 OS 限定，没有转发给 genai；
中继自身另有一个固定 16 KiB 读缓冲。

- 首轮无尽响应：不进入审批，`model_requests = 1`，无 Tool 记录。
- 续轮无尽响应：保留首轮 Completed 回执与摘要，`model_requests = 2`，没有第三次连接。
- 传输中取消：fixture 确认正文已开始发送（低于限额）后才取消；只接受 Cancelled，
  fixture 观察到上游连接关闭，无审批、无额外连接。

### 独立验收（dd8ef33）三项 P2 的修正

| 发现 | 回归测试 | dd8ef33 上的结果 | 修正后 |
| --- | --- | --- | --- |
| F1 gzip 解压绕过线上限额 | 小于 256 KiB 的 gzip 正文解压为 64 MiB，200 与 500 两种状态 | 自动解压，由解码后检查才拒绝 | 不发送 Accept-Encoding、不解压，失败且未进入审批 |
| F2 64 KiB 请求限额截断合法续轮 | 65,536 字节 ASCII 参数；40,000 个需转义控制字符（约 240 KB 线上） | 续轮被截断 | 两轮完成，续轮参数原样回传 |
| F3 close 定界的截断体被当作成功 | 完整合法工具提案 + 无尽空白，无长度/分块 | 进入后续流程，未报超限 | 报 byte limit，未进入审批 |
| F3 超限分类竞态 | 多线程运行时连续 25 次无尽响应 | 本机 3×25 次未复现 | 改为在释放套接字前写入原因，结构上消除窗口 |

上表"dd8ef33 上的结果"为把 src/ 换回 dd8ef33、保留新测试实测（暂时关闭 Accept-Encoding
断言以观察各项具体失败）。
- 原有 7 项 Ollama 往返测试不改即通过，包括解码后超限的两个负例。

`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、
`cargo test --workspace --locked` 全部通过，工作区共 44 项测试。

## 剩余限制

- 慢速滴流只受 90 s 整体超时约束，没有空闲/首字节超时。
- 中继只适用当前明文回环 Ollama；远端 TLS provider 需另行设计（例如按域名 resolve 到中继）。
- 同机其他进程若抢先连上临时端口，本次请求会失败（拒绝服务），不能注入响应以外的身份。
- 未在真实 Ollama 与 OpenTUI 上复跑。按项目规则，这需要用户另行批准模型资源。
