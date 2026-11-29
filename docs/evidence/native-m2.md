# M2 原生模型与工具闭环

2026-11-29，macOS arm64。OpenBox 复用 M1 的 `Execution` 和 `sha256_text`。本轮的
headless 命令与离线测试调用同一个 `openbox_native::NativeModel`，先通过
rust-genai 0.7.6 的原生 Ollama adapter 打到本地 HTTP fixture，再用 Ollama 0.40.16
推理真实的 Qwen3 14B Q4_K_M。所选本地模型制品摘要为
`bdbd181c33f2ed1b31c972991882db3cf4d192569092138a7d29e973cd9debe8`。

## BC-003、SEQ-009、AC-005 与 AC-015

- Rust 执行层向固定的 loopback Ollama `/api/chat` 发送非流式请求。第一轮携带封闭
  SHA-256 工具 schema，只有 `text` 字符串字段。工具提案匹配目标模型、完成信号和
  调用身份后，沿用 M1 校验并冻结实际参数。模型只产生提案。可信调用方获得
  Invocation ID、归一化 call ID 和待审文本，并决定这次提案是否放行。
- 允许后从同一个 Invocation 取得 Tool 回执。第二轮按原用户消息、assistant 工具调用、
  Tool 回执的顺序重送。rust-genai 在进程内按归一化 call ID 关联结果。当前 Ollama
  adapter 的请求 wire 按此顺序表达单次工具调用，Tool 消息不携带匹配 ID，离线按实测
  形状验证。多工具与需要重放思考内容的模型待增加相应映射。[^adapter]
- 每次 run 最多发两次模型请求，输出每轮最多 256 token，暂停思考模式，请求超时
  90 秒。报告包含尝试次数、模型名、每轮 token 用量、停止原因、工具审批与回执。
  等待审批时拒绝或取消会终止本次 run。取消在途请求会结束本地等待，远端是否停止
  仍未知。第二轮失败保留本次内存中的工具回执，传输和执行层均无自动重试。
- 这是单 Tool、单提案、单进程的有界闭环。实际产物配对为本机编译的 Rust 命令与
  锁定的本地 Ollama 模型。持久恢复、流式中断、第二种模型协议、rmcp 和 OpenTUI
  配对分别验收。[后续 OpenTUI 验收](native-m2-tui.md)补齐了 M2，CP4.2 的第二种模型协议和 rmcp 仍待验。

## 验收

离线 fixture 实际接收两个 HTTP 请求，按完整 JSON 对照第一轮工具 schema、第二轮三条
消息的顺序和 Unicode 参数与精确回执。负例覆盖拒绝、等待中取消、在途取消、非法参数、
未知工具、多工具提案、未结束响应和第二轮 HTTP 错误。工作区 23 个测试、格式检查和
Clippy 通过。

同一个本地模型做了两道独立的合成任务。每道均为两次真实 HTTP 模型请求和一次经审批的
SHA-256，无云端调用。用 Python hashlib 对两道任务的实际 UTF-8 输入独立复算。

| 任务 | 模型证据与验收 | 用量（输入 / 输出 token） | 耗时 |
| --- | --- | --- | --- |
| 取摘要末 12 位并生成凭证 | FAIL。预期 `BOX-5f63ff4a4d63`，实际 `BOX-3453606aa134016f`，模型从哈希中间截取了字符串 | 222 / 52 与 214 / 18 | 15.735 秒 |
| 把完整摘要填入凭证 | PASS。调用 `call_ccw7jf8y` 回执为 `11830e46fc5b8660f80a8ab3357eca3e64c00950027e03552da4c1517f28cdae`。第二轮模型返回原样加前缀的凭证并完成，逐字节校验通过 | 230 / 52 与 219 / 60 | 9.554 秒 |

通过的命令二进制 SHA-256 为 `3a5cc66b953fee7ba330d91a23d68c9a8461f605fc5bf944682a143ce8c50e80`。
Cargo.lock SHA-256 为 `28a01bf1a31679fc402bb0dd53324dd39a2ebfbc3d6a9ad27659bea2616e77f3`。
rustc 1.99.1，debug 构建。真实样例只批准预期的合成文本。

```sh
cargo test --offline --locked -p openbox-native --test ollama_roundtrip
cargo run --offline --locked -p openbox-native --example ollama_receipt -- --approve
```

第二条命令使用本机 `127.0.0.1:11434` 的 `qwen3:14b`，每次生成新的合成输入。

[^adapter]: [genai 0.7.6 的 Ollama 序列化实现](https://docs.rs/crate/genai/0.7.6/source/src/adapter/adapters/ollama/adapter_shared.rs)
