# H18 原生模型/工具循环中的 context_archive_read

2026-12-04，macOS arm64（用户本机），离线 fixture，无模型请求、无下载。用户本次同意了离线编译与测试
（`cargo fmt/clippy/test --workspace`，串行，`-j 4`）。基线 `226f566`（H17 合并点），工单 haoxiang-xu/PuPu#511。
合同见 contracts.md 的 BC-047 / SEQ-043 / AC-104。

## 做法

- `crates/openbox-native/src/archive_tool.rs`：只读 Tool `context_archive_read`。参数封闭：`archive_id`（schema 只枚举
  当前归档）、`source_id`、`offset`、`limit`（1–4096 字符）。返回 `openbox-context` 既有的
  `unchain.compression_read_page.v1` 分页，并附 `call_id`。
- **作用域**：只有本次请求的视图被 Trim 归档时才提供该 Tool；先按只含 `sha256_text` 的开销规划，出现归档后把读取 Tool
  的定义计入固定开销重新规划。每次查找都经共用 `Execution` 提交，模型只对“当前快照的归档 ID”这一资源有 `Allow`；
  换视图时 `replace_policy`，旧归档立即失效。进入 SHA-256 效果阶段时授权整体替换，不再可读。
- **快照寿命**：查找从规划时拥有的转写副本确定性重建同一归档（同一预算与开销），不借用正在增长的转写。
- **拒绝**以配对的 Tool 结果返回（`openbox.context_archive_read.error.v1`），模型可以纠正：`invalid_arguments`、
  `archive_out_of_scope`（本 run 未发放，含其他 run 的归档）、`archive_expired`（本 run 发放过但已被替换）、
  `source_out_of_scope`、`invalid_page`、`call_id_conflict`。不提供时调用读取 Tool、或调用 ID 重复，按既有规则以
  `ModelOutput` 失败，零审批。
- **有界**：每 run 最多 4 次读取，之后仍须提出唯一一个 `sha256_text` 调用（既有审批门不变）。
- **迟到/取消**：查找持有派发许可时若已取消，按 `Stopped` 结算为 `Cancelled`，结果丢弃，run 以 `Cancelled` 结束，
  返回的转写不含这个读取调用。已结算的读取往返写入 `RunReport.transcript`，后续失败也保留；`RunReport.archive_reads`
  记录每次查找（含拒绝）的调用 ID、请求的归档与来源、结算结果、拒绝码和原文摘要。

## 结果

| 用例 | 结果 |
| --- | --- |
| 脚本模型从实际请求的归档标记取 ID，读取被裁掉的首条消息，从配对结果取出暗号并调用 `sha256_text`，最终答案 | `BOX-<sha256(PELICAN-7)>`，3 次请求；首个请求的视图中不含暗号 |
| 错 source、越界分页、他人归档三次拒绝后纠正 | 拒绝码依次正确，第 4 次读取成功并完成任务，6 次请求 |
| 连续 5 次读取 | 第 5 次以 `too many archive reads` 失败；4 个已结算读取都成对保留 |
| 无归档时调用读取 Tool | 未提供该 Tool；`ModelOutput` 失败，零审批、零查找，转写不变 |
| 上一 run 的归档 ID 在下一 run 使用 | `archive_out_of_scope` |
| 读取提案返回后取消 | `Cancelled`，转写等于输入历史，无迟到结果 |
| 读取复用历史调用 ID | `ModelOutput`，零查找，转写不变 |
| 单元：授权替换后旧归档 `archive_expired`；同 ID 不同参数 `call_id_conflict`；10 种参数/来源/分页拒绝；取消后结果丢弃 | 通过 |

`scripts/archive_mutation_check.py` 对 19 处校验做单点变异（区分过期与越权、取消后丢弃、封闭参数、来源错误码、
授权替换、无快照拒绝、每 run 上限、调用 ID 重复与长度、已结算读取保留、读取 Tool 定义计入预算、取消记录、
已发放归档记录、读取结果的预算检查、最坏读取往返预留、读取提案按估算器口径比较、撤下读取 Tool 时标记不再指向它、写入前检查转写可接续），19/19 被测试抓住，并作为 CI 的 `archive-mutation` 任务运行。

## 协调方验收（a0e4482）后的修正

| 发现 | 修正 | 回归 |
| --- | --- | --- |
| M1 读取结果不做预算检查，合法读取让 run 以 `BudgetExceeded` 失败 | 成功页先试规划“下一次请求 + SHA-256 往返占位”，放不下改为配对拒绝 `page_too_large`；页里去掉重复的 `message` 对象（S5） | 8192 窗口 4 次、4096 窗口 4 次整页读取都完成任务，4096 时出现 `page_too_large`，每次请求估算都不超预算 |
| M2 读取 Tool 定义计入预算无测试 | 抽出 `sha256_definition()`，测试按“视图 + 两个定义”独立算出首个请求的估算并比对 | 变异“不计读取 Tool 定义”被抓 |
| M3 取消的查找记录无测试 | 抽出 `settle_read`，单元测试断言取消时恰好一条 `Cancelled` 记录且结果不入转写；集成测试不再是空集恒真 | 变异“取消不记录”被抓 |
| M4 同 run 内过期归档无集成测试 | 6144 窗口下一次读取让视图换出新归档，再用旧 ID 调用 | 返回 `archive_expired` 后继续完成任务 |
| S1 | 重建归档 ID 不一致改为硬检查，返回 `archive_unavailable` | — |
| S2 | `archive_unavailable`、`page_too_large` 写入合同 | — |
| S3 | 读取调用 ID 超过 256 字节的集成测试 | 变异被抓 |
| S4 | 注释与合同写明 run 隔离来自独立 `Execution` | — |

H17 既有用例（包括逐字节的线上请求断言）不改即通过：没有归档时请求只带 `sha256_text`，与改前相同。
`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、
`cargo test --workspace --locked` 全部通过。

## 剩余限制

- 只在当前 run 与当前快照内有效；不声称持久归档、Summary、Memory 或真实模型的使用质量。
- 读取 Tool 定义计入预算，但估算仍是 Unchain P0 字符/字节规则。
- run 仍要求以一个 `sha256_text` 提案结束；读取后直接文字作答会被拒绝（H17 的既有约束）。
- Host 与 OpenTUI 仍是单次 `run`，空历史永远不会归档，因此该 Tool 目前只在 `run_turn` 接续长历史时出现。
- GitNexus MCP 本次连不上，改动前的上游影响按源码人工核对：`complete` 只被 `run_turn` 调用，
  `RunReport` 新增字段，Host 只按字段名读取，不受影响。

## 第二轮验收（182f45a）后的修正

| 发现 | 修正 | 回归 |
| --- | --- | --- |
| M1b 拒绝往返不检查预算，照提示改小页重试仍会 `BudgetExceeded` | 只有“当前转写 + 一次最坏读取往返（含拒绝）+ SHA-256 占位”放得下时才提供读取 Tool；读取提案正文与参数各限 512 字节（S9） | 4 组验收输入（减半重试）完成；3 种内容 × 190 个窗口 × 1/4 次读取全部完成；3000 窗口仍走到 `page_too_large` 后改小页完成 |
| S7 | 合同写明 SHA-256 占位是策略余量，超出时审批前失败、不执行 | — |
| S8 | 页中保留 `"message": null` | — |

## 第三轮验收（6d618e2）后的修正

| 发现 | 修正 | 回归 |
| --- | --- | --- |
| M1c 读取提案上限按原始字节检查，预算按转义后大小估算，引号/控制字符会超出预留 | 新增 `openbox_context::cost_within`，用预算的同一估算器把“实际提案 + 它可能得到的最长拒绝”与最坏往返逐项比较；不再有单独的字节上限 | 填满上限的 `"`、U+0001 提案在审批前以 `ModelOutput` 拒绝、转写不变；2 种内容 × 4 种填充 × 190 个窗口无预算错误；`longest_refusal` 覆盖全部拒绝码 |
| 建议：撤下读取 Tool 后标记仍写 `read_tool: context_archive_read` | 不提供读取 Tool 的请求里，标记的 `read_tool` 为 null（估算仍按原标记，保持上界） | 所有自适应用例逐个请求核对标记与提供的 Tool 一致 |

## 第四轮验收（66abf4f）后的修正

| 发现 | 修正 | 回归 |
| --- | --- | --- |
| M5 读取提案正文以 `[UNTRUSTED_CONTEXT_ARCHIVE]` 开头会写进返回的转写，之后每一轮都在发送前失败 | 写入前用与 `run_turn` 接纳相同的条件（`admissible`：大小、配对、`trim` 接受）检查“转写 + 提案 + 最长拒绝”，成功页同样检查；不满足即 `ModelOutput` | 该提案被拒、转写不变，用返回的转写开下一轮能完成任务；正常读取后返回的转写也能接续 |

已知但不在本 PR 修：H17 的最终答案（`sha256_text` 之后的文字回复）若以归档标记开头，同样会写进转写并让之后每一轮失败。这是原生线既有缺陷，需要单独工单。
