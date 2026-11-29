# ADR-0003：选择 rust-genai 作为统一模型接入库

- 日期：2026-10-25（America/Vancouver）
- 状态：**ACCEPTED / [M2 的本地 Ollama 闭环已验](../evidence/native-m2.md)**
- 范围：模型厂商协议适配；不改变 [ADR-0002](0002-shared-execution-core.md) 的运行核心职责。
- 研究依据：[共享模型接入与维护团队核验](https://github.com/haoxiang-xu/central-workspace/blob/aa59a7fbc393b9cd99c497de8e9dcd72366df8bb/data/projects/haoxiang-xu--central-workspace/research/agent-harnesses/model-access-2026-10-25.md)。

## 决定与理由

选择 [rust-genai](https://github.com/jeremychone/rust-genai)，Cargo 包名 `genai`，作为 OpenBox 的统一模型接入库。采用外部 crate；本次不 fork、不复制上游源码，也不额外部署模型网关。

它提供原生 Rust 的多厂商调用入口，减少我们逐家维护协议的成本。主导作者有可核实的 Netscape、Oracle、Adobe 经历，但维护贡献仍集中，不能将个人经历视为这些公司的维护承诺。维护状态和升级影响需要持续复核。

Rig 保留为研究参考；agentgateway 等独立网关不是本次默认部署依赖。此决定不表示这些方案在所有场景下较差。

## OpenBox 与上游各自负责什么

调用关系为：`OpenBox Model Effect → 模型 adapter → genai → 厂商服务`。

- `genai` 负责其支持的厂商请求、协议转换与流式响应处理。
- OpenBox 的 adapter 将模型事件与错误映射到自己的 intent/receipt，保留 call/attempt 身份、usage、停止原因、原生字段及有权回查的证据；领域状态不直接依赖上游类型。
- OpenBox 继续拥有授权、审批、预算、工具执行、取消监督、Journal、恢复与 compact 产物安装。上游返回 tool call 只产生待校验的工具提案，不直接执行工具。
- 主动监听需要推理时、Agent.as_tool 的 child Run、显式提供模型服务的 Callable，以及 Summary，都通过同一模型接入实现；确定性 Tool 和 Trim 仍为零模型请求。
- 请求超时、断流或取消的结果按 OpenBox 身份与效果合同结算；适配库的重试机制不能代替领域重试许可，也不能自动重放工具副作用。

统一接口不意味着全部厂商特性无损。opaque reasoning、签名、工具链等必要信息若无法保留，应明确报告不支持或拒绝对应组合，不静默降为文本或丢弃。

## 版本、许可与升级

本轮阅读的发布基线为 [v0.7.1](https://github.com/jeremychone/rust-genai/tree/v0.7.1)，不是 `main` 的 WIP，也不是已部署版本。实际接入时固定经验证的发布版、features 与 Cargo.lock，并记录 MSRV、目标平台及依赖成本。

M2 锁定 [0.7.6](https://crates.io/crates/genai/0.7.6)，实际发布物包含 MIT 和 Apache-2.0 许可。本地 HTTP 关闭默认 features，Cargo.lock 固定依赖。目标机的版本与制品摘要见 [M2 验收](../evidence/native-m2.md)。

厂商接口变化由上游跟进，我们审查版本差异、验证实际产物后升级；已打包 OpenBox 不会随上游发布自动更新。对上游尚不支持的能力，明确返回限制；任何 fork 或源码引入另行记录原因与退出路径。

## 接入时的验证范围

沿用 [BC-003、AC-005/015](../contracts.md) 与 [BC-007、AC-010](../contracts.md)。后续完整验收：

- 严格 fixture 与真实 provider 分开报告；核对至少两轮工具往返的 ID、流式参数、结果关联、签名/opaque 字段、Unicode 分块、usage 与未知停止/错误原因。
- 验证断流、超时、发送后 Unknown、取消及资源收尾，确认不会重复执行工具或把未知结果记为成功。
- 对 Summary 另验连续至少三轮压缩后证据、工具链、未完成事项和实际任务续做；库的序列化通过不能代替该验收。
