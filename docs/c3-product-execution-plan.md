# C3 product chat execution plan (checkpoint 4)

Status 2026-12-03: slice 1 (template contract and pre-dispatch admission, BC-045/AC-065 in `contracts.md`) implemented; later slices planned. Execution location follows the coordinator's recommended option A, not yet confirmed by HAOXIANG point by point. Owner: Claude (implementation). Codex: PuPu integration and independent acceptance. Source requirements: PuPu `docs/implementation/openbox-cli-final-delivery-plan.md` rows 4/“Next required external delivery”, OpenBox CP3.1–3.3 (`engineering-milestones.md`), BC-014/015, AC-021/022, and the 2026-12-01/12-02 Codex handoffs.

## 1. What “done” means

A PuPu ordinary chat that selects a C3 Box runs the selected harness **and** its Shell / MCP-stdio / Skill-script effects inside a pinned Linux guest. Every declared boundary (files, network, processes, resources, cleanup) is observed on the real backend, not inferred from configuration. A closure or guarantee that cannot be provided refuses before dispatch; there is no silent host fallback (`qa_host_in_memory`, host cwd, CLI Plan/read-only mode and path guards never count as isolation).

## 2. Execution location (decision required)

| Option | Harness (ACP adapter + CLI) | Shell / MCP stdio / Skill scripts | Model traffic | Meets row 4? |
| --- | --- | --- | --- | --- |
| **A. Harness in guest (recommended)** | guest | guest | guest → vsock → Host proxy → the one configured endpoint | Yes |
| B. Harness on host, tools in guest | host | guest via OpenBox tool broker | host | Only for PuPu-broker tools; CLI-native Shell stays on host, so not for “product chat” |
| C. Host process + Seatbelt | host | host | host | No (not an OS boundary for effects) |

Option A keeps the existing Host↔ACP contract: the Host talks ACP to an adapter whose stdio is a guest control channel instead of a local pipe. Approvals, questions, receipts, cancel and cold recovery keep their current Host semantics. PuPu Core tools (`pupu_tools` MCP → Unchain on host) are *host* effects; in a C3 chat they must either be disabled or reimplemented as guest-side tools. Remote MCP servers are labeled remote: their effects are not guest-isolated.

## 3. Backend and closure

- Backend: vfkit 0.6.4 (SHA-256 `0ed83fc8…652d`) on macOS arm64 with `kern.hv_support=1`; refuse otherwise. Apple `container` stays a later candidate.
- Kernel/base: Alpine 3.23.8 aarch64 virt ISO (`a7a629b6…6f94`), kernel 6.18.60-0-virt. The ISO initramfs already carries `virtiofs`, `fuse`, `squashfs`, `ext4`, `overlay`, `virtio_blk`; `vsock`/`vmw_vsock_virtio_transport` are in the ISO's `modloop-virt` and can be loaded from a read-only block device. No new kernel download.
- Harness closure (Linux arm64): pinned Claude ACP 0.113.0 + Claude CLI, Codex ACP 2.12.1 + Codex 0.172.0 + a JS runtime, libgcc/libstdc++. `engine_readiness.py` already pins their extracted SHA-256s, but **the bytes are not on this machine** and must be fetched from the pinned upstream releases (see §7).
- Packaging: one read-only squashfs/ext4 image per template revision (closure + guest agent), attached `virtio-blk,readonly`; template digest = digest of image + kernel + initramfs + vfkit + guest agent.

## 4. Declared guarantees and how each is measured

| Boundary | Guarantee | Measurement |
| --- | --- | --- |
| Files | Guest sees only the template image (RO), a private writable tmpfs with quota, and the explicitly selected workspace via virtio-fs (RW or RO per policy). No other host path. | host canary files outside the workspace are absent in guest; writes outside workspace land only in guest tmpfs; host bytes outside workspace unchanged (digest before/after) |
| Network | No NIC. Only vsock to a Host proxy that forwards to the single configured model endpoint. | guest `/sys/class/net` = `lo`; connect to host LAN/loopback IPs fails; proxy refuses any other destination; byte counts per connection |
| Processes | Guest processes invisible to host and vice versa; Stop kills the guest. | host `ps` shows only vfkit; guest `ps` shows no host processes; after Stop the vfkit process group and temp dir are gone |
| Resources | vCPU and RAM fixed per instance; writable tmpfs quota; per-tool wall-clock timeout. | guest `nproc`, `MemTotal`; tmpfs `ENOSPC`; OOM in guest does not affect host |
| Cleanup | Instance stop is supervised; unconfirmed cleanup is `Unknown`. | process-group and temp-dir checks after normal stop, timeout, cancel, Host SIGTERM/SIGKILL |

Proposed resource envelope (to be measured, not assumed): 2 vCPU, 2048 MiB RAM per chat instance (the Claude CLI alone exceeded 256 MiB in earlier labs), 256 MiB writable tmpfs, at most 2 concurrent instances on a 12-core/18 GiB host. The 512 MiB figure from an earlier proposal is not used.

## 5. Contracts to add (drafts, frozen when implemented)

- BC-045 Box instance: CLOSED `{template_digest, backend:{name,version,sha256}, resources:{vcpu,memory_mib,tmpfs_mib}, workspace:{root,mode}, network:{model_endpoint}, guarantees_requested}` → `{instance_id, generation, guarantees_effective}` or refusal before boot.
- SEQ-041: admit → verify closure digests → build/attach images → boot → guest agent hello (nonce) → measure guarantees → ACP initialize over guest channel → session → prompt … → Stop: fence broker → ACP cancel → guest agent stop → vfkit exit → process group + temp dir confirmed → `closed` or `Unknown`.
- AC-065 matrix: §4 rows per engine, plus Shell create-file allow/deny, MCP stdio inside guest, Skill script inside guest, refusal when hv unsupported / closure missing / digest mismatch, Stop during tool, Host crash during run, cold recovery of a C3 chat (identity includes template digest).

## 6. Slices

1. Guest substrate (no harness): Rust Host box driver boots the pinned kernel + generated initramfs with a busybox guest agent, attaches modloop RO, virtio-fs workspace and a control channel; runs a Shell command in the guest; measures §4. Needs no download.
2. Model proxy over vsock; ACP over guest channel with the Linux harness closure (needs §7 downloads).
3. Host integration: `--offline-pupu-chat-acp` gains a C3 execution mode selected by the Box binding; Shell allow/deny effect in guest; MCP stdio and Skill script in guest.
4. Failure/cleanup matrix, cold recovery identity, PuPu Main contract hand-off to Codex.

## 7. Authorizations needed from the user

- Local VM runs for development and tests (proposed ≤2 concurrent, 2 vCPU / 2 GiB each, offline, no NIC).
- Downloading the Linux closure from the pinned upstream releases listed in `apps/openbox-box-probe/engine_readiness.py` (Claude ACP 0.113.0 + CLI ~485 MB, Codex 0.172.0 ~314 MB, codex-acp 2.12.1, bun 1.3.14 ~87 MB, jq 1.8.1, Alpine libgcc/libstdc++). Each archive is verified against the pinned digests before use; nothing is redistributed.
- Choice of execution location (§2).
