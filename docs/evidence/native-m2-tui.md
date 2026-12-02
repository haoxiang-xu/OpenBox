# M2 OpenTUI 与 Rust 后端验收

2026-11-29，macOS arm64，Bun 1.3.14，OpenTUI Core/React 0.8.0，React 19.2.0，
Rust 1.99.1 debug 构建。原生 M2 的 headless [模型验收](native-m2.md)与终端路径共用
`openbox_native::NativeModel`、M1 审批执行核心及 genai 0.7.6 的 Ollama adapter。

## BC-012、SEQ-010、AC-019

本次是单终端、单 run 的内存 Host。Bun 启动 Rust 子进程，私有 stdout 管道发送
`{version, endpoint, token, run_id}`。服务只在随机端口的 IPv4 loopback 监听。
每条 HTTP 请求验证 Host 和 bearer，拒绝带 Origin 的请求。退出时 Bun 恢复终端，
关闭子进程输入并等待退出。父进程消失后的管道 EOF 同样结束本次 Host。

| 通道 | 传输形状 |
| --- | --- |
| `POST /v1/control` | CLOSED。start 为 `{type, run_id, prompt}`，respond 为 `{type, run_id, approval_id, decision}`，cancel 为 `{type, run_id}`。请求体上限 32 KiB，本地随机 bearer 由启动管道交接。 |
| `GET /v1/events` | 命名 SSE snapshot，包含 `{run_id, revision, model, phase, approval, result}`。每帧是完整状态，允许跳过中间投影。前端忽略已处理的 revision。 |
| 审批和结果 | Rust 为当前待审 Tool 生成一次性 approval ID，检查它与 run 一致后接受 allow/deny。工具参数由 M1 固定。结果快照携带回答、准确的原调用 ID 和 SHA-256 回执、模型调用次数与 token 用量。 |

F2 提交 → 第一轮模型提案 → Rust 等审批。F3 让共享核心派发工具，原回执进入第二轮模型。
F4 拒绝后产生 Denied，F5 在审批等待或模型请求期间触发取消，再由 Rust 报告终态。
HTTP 202 表示接纳控制命令。取消在途模型请求会终止本地等待，模型服务端是否停止仍未知。
会话随本次进程结束，通用 Box Host 的脱离、重连、重启恢复及多客户端仍待验。

## 验收结果

真实 Bun OpenTUI 通过 PTY 键盘驱动。Python fixture 实际接收 genai 发出的 Ollama HTTP 请求，
检查第二次请求的用户原文、完整 tool call 和精确回执。Pyte 0.8.2 仿真终端读取屏幕终态，
测试另核对终端模式、光标、备用屏幕与 Rust 子进程退出。

| 离线终端用例 | 终态 | 模型请求 | 工具回执 |
| --- | --- | --- | --- |
| 待审批后按 F3 | Completed | 2 | 同一 call ID，完整 SHA-256；模型回答拼了正确凭证 |
| 待审批后按 F4 | Denied | 1 | 无 |
| 待审批后按 F5 | Cancelled | 1 | 无 |
| 第一轮请求在途时按 F5 | Cancelled | 1 | 无 |

直接测 Rust HTTP 合同，验证缺 bearer、Origin、未知版本、额外字段、错误 run ID 与旧审批 ID；
同一审批只接纳一次。格式检查、Clippy 和 Rust 工作区 23 项测试通过。

真实终端使用 Ollama 0.40.16 的 `qwen3:14b`，模型摘要
`bdbd181c33f2ed1b31c972991882db3cf4d192569092138a7d29e973cd9debe8`。
终端输入合成文本 `OpenBox-TUI-d3fc7381ea2b4ab2` 的凭证任务，显示工具参数与调用 ID
`call_ia5azk2j` 后按 F3。两轮分别为 217/39 和 193/60 输入/输出 token。
第二轮完成并在终端显示
`BOX-8f2119095a6feb511f07b9dbc6e538e1206237035439a7ddaa5a49fd7f410889`。
独立用 Python hashlib 对本次输入复算，完整凭证逐字节一致。完整 PTY 运行含退出用时 23.9 秒。

实际配对的 Rust 二进制 SHA-256 为 `d1654839912027b1188ed7ce50219649d52a7b14db4bed41c51af3ac7ab3e260`，
Cargo.lock 为 `45ac26c19336343d37783c84a3a02f53523a583c9c827927ee2b497655325a95`，
bun.lock 为 `ce49bd1b57a6abc5b26d6693928abe9d7dac04ea720a820fc9bee8c8b256a87e`。

**M2 VERIFIED（macOS arm64）。** CP4.2 的第二种模型协议和真实 rmcp 工具验证仍在它各自的范围。

## 后续独立验收

[M1–M3 独立验收](m1-m3-acceptance.md)补充了长审批参数的分页滚动，以及首轮/第二轮超限
回复的负例。回复在 genai 解码后按 256 KiB 校验，超限时终端显示 Failed 并保留已执行
Tool 的回执。HTTP 读取阶段的峰值内存后由 H02 加了线上硬限额，见 [native-h02](native-h02.md)。

## 复跑

从仓库根目录运行，PATH 中准备 Bun 1.3.14 和 uv。默认测试只启动本地 fixture，最后一条命令
显式选择真实的本机 Qwen3。两条都通过终端按键提供审批。

```sh
cargo build --locked -p openbox-native-host
(cd apps/openbox-native-tui && bun install --frozen-lockfile)
uv run --with pyte==0.8.2 python apps/openbox-native-tui/test/terminal_roundtrip.py --host target/debug/openbox-native-host
uv run --with pyte==0.8.2 python apps/openbox-native-tui/test/terminal_roundtrip.py --host target/debug/openbox-native-host --real
```
