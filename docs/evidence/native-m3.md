# M3 上下文预算与裁剪

2026-11-30，Apple M3 Pro（macOS arm64）。`openbox-context` 提供预算解析、确定性 token
估算、历史裁剪和原始证据回查。实现复用已有的 Serde、serde_json 与 sha2 依赖。

## BC-007、SEQ-007、AC-101（原 AC-053）

- 输入是固定模型窗口、输出保留量、传输余量和已单独计入的固定开销。估算与 Python
  P0 规则一致，即取文本字符计数和规范 JSON UTF-8 字节计数中的较大值，再加入图片和
  PDF 页数费用。provider 实际 tokenizer 由后续的模型编译验收校准。
- 以原始 JSON 消息为来源。system/developer 指令和最新用户轮一直保留。并行调用按
  ID 逐个匹配，跨轮的调用及结果形成一段不可拆的范围。未结算调用或孤立结果所在轮
  保留。无法满足预算时返回错误。已生成的归档标记与已知的截断 Tool 预览拒绝作源。
- Rust 一次统计原始消息的费用与跨轮区间，只在合法边界上对单调的裸后缀做二分。
  再计入完整归档标记，确认剩余消息和固定开销合计满足预算。直到选出切点才为被裁掉的
  原文生成归档的哈希和索引。已识别的工具条目缺少有效 ID，或多个未结算调用共用同一个 ID 时明确失败。顺序重用同名工具仍然支持。
- 模型视图只引用当前完整快照。按 scope 内的 source ID 返回原始 JSON 消息，或按
  Unicode 字符分页，带整条规范 JSON 的 SHA-256。归档工具链记录每个调用和结果各自的
  source ID。结果借用源快照，持有结果期间 Rust 禁止修改或释放该快照。
- 通过范围为离线、本地内存的预算和裁剪。源消息的取值为 Rust JSON 对象，支持的 provider
  工具条目包括常见的 Chat Completions、Anthropic、Gemini、Responses 与 MCP 审批格式。
  durable archive、模型侧证据 Tool、Rust 主链安装/CAS 和重启恢复另行验收。

## 固定 Python 对照

从 Git 归档提取 Unchain `9af29599b4e93f36eb2b93fefd1abb51907dfff9`。实际
`ContextCompressor(mode="trim")` 与运行时协议、预算、编译和后缀费用模块均加载自该目录。
协议 manifest 的实际摘要为
`sha256:8bb1c7d474eed7bd82f906ac6cd88a6b7e073a23f46319cf500ebbd6b50ff17b`。
源解释器 Python 3.12.11。

- 7 组预算参数、5 组 token 计数、77 组裁剪输入（其中 64 组使用固定随机种子）。
  比对成功视图和错误分类。对归档同时比对归档 ID、原始消息、工具配对和精确分页。
- 专门覆盖并行工具跨轮、Gemini 重用同名工具、未完成/孤立结果、图像与 PDF 成本、迟到指令、
  固定开销与保留内容超预算。另在 Rust 端拼接多页 Unicode 原文并验证错误引用和页界。
- 实际请求模型次数为 0。Rust 工作区 28 项测试、格式检查和 Clippy 通过。

## 性能

同一批合成消息，每组 3 次热身、20 次测量，串行运行。解析输入在计时外。完整裁剪使用
全新内存归档，包含计算归档身份和生成视图，不含磁盘、模型、网络或 provider tokenizer。
Python 运行实际固定版实现并验证内存归档，Rust release 构建使用借用源快照的实现。
完整裁剪的倍数包含 Rust 数据结构和算法改变的收益。

| 用户轮 / 消息 | Python 预算 p50 / p95 | Rust 预算 p50 / p95 | Python trim p50 / p95 | Rust trim p50 / p95 | trim p50 倍数 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32 / 97 | 0.521 / 0.543 ms | 0.027 / 0.027 ms | 7.365 / 7.497 ms | 0.164 / 0.183 ms | 45.0× |
| 256 / 769 | 4.100 / 4.484 ms | 0.217 / 0.230 ms | 64.840 / 81.267 ms | 1.417 / 1.459 ms | 45.8× |
| 1,024 / 3,073 | 16.483 / 20.166 ms | 0.871 / 0.928 ms | 304.957 / 326.932 ms | 5.807 / 5.975 ms | 52.5× |

每组检查 Python/Rust 原始估算、最终估算、保留消息数和归档 ID 一致。数据是本机单次
基准，适用于表中的合成历史，不代表 PuPu 端到端提速。

## 后续独立验收

[M1–M3 独立验收](m1-m3-acceptance.md)补齐同消息重复工具 ID、迟到重复结果和浮点 JSON
保真回归。准确解析与 Python 规范编码同时参与归档摘要，256 个固定数值和 10,049 个
独立样例均一致。修复后重新测量的 1,024 轮裁剪中位耗时为 Python 321.442 ms、
Rust 6.409 ms。初次基准数据保留在上表。

## 复跑

使用已安装 Unchain 依赖的 Python 3.12+。从 OpenBox 根目录运行：

```sh
python -I scripts/capture-m3-unchain.py /path/to/unchain > /tmp/openbox-m3-unchain.json
cmp /tmp/openbox-m3-unchain.json crates/openbox-context/tests/fixtures/m3-unchain.json
cargo test --offline --locked --workspace
cargo build --offline --locked --release -p openbox-context --example m3_benchmark
python -I scripts/capture-m3-unchain.py /path/to/unchain --benchmark /tmp/openbox-m3-bench.json
target/release/examples/m3_benchmark /tmp/openbox-m3-bench.json
```
