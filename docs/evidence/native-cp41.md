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
