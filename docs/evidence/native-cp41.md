# CP4.1 原生 Rust 执行核心首个切片

2026-11-29，OpenBox 架构基线 `00f605f`。对应 [CP4.1](../engineering-milestones.md#c4原生-rust-路线形成自己的真实闭环) 和 [BC-008、AC-011、SEQ-005](../contracts.md#bc-008未来能力提案--共同准入结算核心design_pending)。本切片完成内存中的准入与结算，CP4.1 其余项继续为 IN_PROGRESS。

参考固定的 Unchain `9af29599b4e93f36eb2b93fefd1abb51907dfff9`。`Tool.invoke` 解析参数并直接执行普通工具。耐久工具执行器在执行前绑定调用身份、授权与运行 fence，并在恢复路径复用或结算既有回执。本次迁移普通调用和执行所有权的语义，耐久存储留在后续切片。

同一个 Rust 执行对象接纳可信宿主传来的 Callable 和 Observer 提案。它保留调用来源、固定意图和一次派发许可。Observer 提案绑定已发布的 run、generation、revision 和 phase。审批、策略变更、取消和回执遵循同一组状态转换。驱动在状态机外执行，交回实际回执。取消发生在已经领取派发许可之后时先记录 CancelRequested。无法确定效果时保留 Unknown，迟到回执用于原调用对账。

| 证据 | 范围 |
| --- | --- |
| 实际 Rust 库及确定性字节变换驱动 | Callable 和 Observer 完整经过同一准入、审批、派发和结算入口，保留调用来源和实际结果 |
| 负例 | 未授权审批、无交互、同键不同意图、重复派发和回执、旧或已关闭的 Observer frame、策略撤销、取消竞态及未决回执 |
| 下一次配对 | Rust Host 在进程边界认证 actor、校验参数 schema、监督驱动并将真实回执送入本库。跨进程故障和持久恢复分别验收 |

调用身份、等待和回执目前仅存活于本地执行对象。调用方负责约束生命周期与数据大小。完整 Python 对照、Host 接入、真实 I/O、持久 journal 和模型调用仍待验证。

## M1 本地验收

`openbox_execution::sha256` 把普通 Callable 和当前 phase 的 Observer 提案接到同一个
`Execution`。两种来源共用权限、审批、取消和结算。用不同输入和相同局部 ID 验证结果仍
回到各自的 Invocation。普通 Callable 可以直接执行，无须创建 Agent Run。

### BC-008、SEQ-005 与 AC-011

- 调用方提供经过认证的来源及能否交互。Tool 参数为封闭 JSON 对象，只接受一个字符串
  `text`。JSON 上限 512 KiB，解码后的 UTF-8 上限 64 KiB。重复或未知字段、非对象、缺失
  字段和非法 JSON 返回 `InvalidInput`。Python 的 JSON 修复与重复键覆盖行为在此入口收紧。
- 准入按来源身份和固定能力 `sha256_text`、资源 `inline_text` 授权。Callable 身份包含
  actor、scope、call ID。Observer 身份包含 actor、run、generation、revision、phase
  和 proposal ID。执行对象比较解码后的意图。同身份同文本复用原 Invocation，同身份不同
  文本返回冲突。旧 phase 拒收。
- 进入 Ready 后只发出一次派发许可，同步计算并结算原 Invocation。回执包含 64 字节的小写
  十六进制 ASCII。审批拒绝、无交互、越权与派发前取消均无 Tool 回执。派发后取消和未知
  结果对账在执行核心的独立测试中验证。每次本地进程使用自己的内存状态。
- 本地测试的生产入口为实际 Rust Tool 与执行库，输入输出由测试直接检查。Python 对照使用
  固定源码的实际 `Tool.invoke`，提供同一能力的 Python 函数。制品配对只覆盖本地测试，
  Host 接入、慢 I/O、跨进程授权与重启恢复待验。M1 记为 VERIFIED（本地），CP4.1 仍为
  IN_PROGRESS。

### 验证记录

2026-11-29 使用 `git archive` 提取 Unchain
`9af29599b4e93f36eb2b93fefd1abb51907dfff9`。在实际执行 Tool 的 Python 3.12.11 进程
核对 `unchain`、协议模块和 `tools.tool` 均来自该提取目录。实际 manifest 通过上游严格
解析，摘要为 `sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。
此配对为源码模式。记录的 9 个样例中，4 个摘要逐字节一致，5 个参数错误归入
`InvalidInput`。同一固定源码另跑 8 个 Python 生命周期用例，覆盖等待审批、拒绝、
下一次调用的身份、实参变化、重复完成复用、取消与结果不确定。Python 的持久恢复是参考行为。

在 OpenBox 根目录用已安装 Unchain 依赖的 Python 3.12+ 重采集并比较：

```sh
python -I scripts/capture-m1-unchain.py /path/to/unchain > /tmp/openbox-m1-unchain.json
cmp /tmp/openbox-m1-unchain.json crates/openbox-execution/tests/fixtures/m1-unchain.json
cargo test --offline --locked --workspace
```

Rust 工作区 18 项通过。格式检查和 Clippy 通过。M1 发出零模型请求。
