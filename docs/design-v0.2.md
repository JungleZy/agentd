# AgentD design v0.2

本文是一次基于真实源码和公开仓库的架构审视、取舍记录与下一阶段实施方案。
它补充 `docs/design-v0.1.md`，不替代 v0.1 已经确定的边界。文中关于当前实现的判断均指向仓库中的 crate、文件或函数，文中关于竞品的判断均来自公开仓库 README、目录和文档页面。

> 调研时间为 2026-12-30。竞品仓库可能继续变化，链接用于复核当时观察到的实现和文档。

## 1. 调研范围、结论和取舍

### 1.1 调研方法

本次调研对 AgentD 完整阅读了 `AGENTS.md`、`README.md`、`docs/design-v0.1.md`、`crates/*` 以及 `crates/agentd-server/static/*`。竞品使用 `gh repo view`、GitHub Contents/Tree API 和仓库内源码检索，而不是根据产品截图猜测实现。

实际核对的仓库如下。

| 项目 | 实际仓库与事实 | 与 AgentD 的比较角度 |
| --- | --- | --- |
| Orca | [stablyai/orca](https://github.com/stablyai/orca)，公开、默认分支 `main`，README 定位为在桌面、移动端和远程运行时运行一组 Bots。仓库包含 Electron/TypeScript 主程序、`mobile/`、`cloud/`、大量 provider、WSL/Windows、远程配对和测试目录。 | worktree、Bot 群、SOUL/MEMORY、结构化 Journal、Needs you、远程主机和终端/聊天切换 |
| OpenBot | [openbot-hub/openbot](https://github.com/openbot-hub/openbot)，README 明确定位为本地优先桌面工作区，支持 Codex、Claude、Gemini、Grok 及更多 ACP/CLI provider。README 还记录 proactivity、每个 Agent 的 session/workspace、Agent-to-agent 消息、共享频道和可选 MCP。 | 角色化 Bot 的活跃感、主动唤醒、权限分级、共享频道和多 provider |
| T3 Code | [pingdotgg/t3code](https://github.com/pingdotgg/t3code)，这是实际存在的官方仓库路径，README 将其称为可从任意电脑或手机控制 Claude Code、Codex 等的开源控制面。文档有线程、worktree、Diff、远程访问、LAN/Tailscale、配对和权限模式。 | 线程上下文、远程配对、跨设备继续、审阅反馈与简单控制流 |
| Claude Squad | [claude-squad/claude-squad](https://github.com/claude-squad/claude-squad)，README 和目录显示它主要是可安装的角色化 Claude Code squad 基础设施，含 Prompt Engineer、Orchestrator、专业 Agent、QA/Reviewer、Memory Agent 和 routine。它不是 AgentD 这种常驻 Rust 运行时。 | 角色协议、分阶段编排、QA 与记忆沉淀，避免误把 prompt/config 仓库当成进程编排器 |
| Vibe Kanban | [BloopAI/vibe-kanban](https://github.com/BloopAI/vibe-kanban)，README 和 docs 记录 workspace、task attempt、Git worktree、实时日志、审批、Diff 行评论、Follow-up、PR/merge 和 10 多种 coding agent。目录有 Rust crates、session/workspace/task 模型和 MCP server。 | task attempt、工作区隔离、实时执行、行级审阅、MCP 与多适配器 |

以下结论只保留适合 AgentD 的轻量内核。公共云中继、手机客户端、插件市场、外部 issue tracker、浏览器自动化和多租户 SaaS 仍然属于 v0.1 的非目标。

### 1.2 Orca 的深入观察

#### 1.2.1 高价值设计，应轻量化借鉴

1. **worktree 不是一个 `git worktree add` 调用，而是有生命周期的对象。** Orca 的 `src/main/workspaces/creation/` 同时有 `worktree-create-concurrency.ts`、创建时序记录、失败分类、工作区 metadata、setup 和内容路径处理。它把并发创建、进度、失败和恢复当作用户可见状态。AgentD 已有 `Provisioning`、`Ready`、`Active`、`Review`、`Retained` 等状态，应补上 operation id、重试/收敛和孤儿检查，而不是复制 Orca 的大规模 workspace catalog。
2. **聊天和终端是同一条 Agent session 的两个视图。** Orca README 明确支持在 Chat UI 和 raw CLI 之间切换并保留上下文。AgentD 可把 run message、PTY 输出和 follow-up 输入统一成一条可重放的消息流，UI 默认显示摘要，必要时打开终端，不要维护两套互不相干的会话。
3. **Bot 群不是静态联系人列表。** Orca 源码有 `src/main/bots/turns/bot-session-mentions.ts`，支持解析本地、客户端和服务器 Bot mention。AgentD 的 `messages` 当前只负责持久化和事件广播，应增加 mention 解析、投递记录、唤醒策略和幂等的 run dispatch。
4. **SOUL、MEMORY、Journal 有不同职责。** Orca `src/main/bots/soul-memory/bot-memory-journal.ts` 将 Bot item 的关闭结果按月份写到 `memory/journal/YYYY-MM.md`，`bot-turn-end-memory.ts` 在 turn 结束时根据可验证的来源、版本和并发 writer 处理 Memory。AgentD 已有 `SOUL.md`、`MEMORY.md` 和 topic notes，但缺少 run 结束后的候选事实、来源、审阅和 Journal。应借鉴“有来源的候选记忆 + 可审计历史”，避免让每次模型输出直接改写稳定 Memory。
5. **Needs you 是记录中的门禁。** `src/shared/window-ownership/bot-open-request.ts` 明确有 `needsYou` target。`chat-worker-approval-prompt.ts` 把 worker 权限请求作为自己的 Journal item，记录选项、revision 和 resolution，并限制只有人可以做某些批准。AgentD 只有 `waiting_user` 状态，缺少结构化问题、可选项、决策人和 revision。下一步应做一个小型 `needs_you` 记录，并让 Run、Task、消息和 UI 共享它。
6. **远程状态卡片强调主机归属。** Orca 的 paired/remote host 相关代码和 README 都围绕远程运行时、工作区、在线状态和继续执行设计。AgentD v0.1 已规定 Host-qualified path 和 snapshot。应只借鉴主机卡片、最后心跳、当前 run 数、需要人处理数，不引入 Orca 的云端中继和移动推送体系。
7. **失败和恢复是产品流的一部分。** Orca 有 worker exit、restart/resume、approval orphan、output cursor、structured journal archive 等模块。AgentD 可用更少的状态实现同样的原则：断线不等于停止，恢复先读 snapshot/event，再由用户明确 retry，不能依靠本地计时器猜测完成。

#### 1.2.2 导致 Orca 过重或不顺手的部分，AgentD 应舍弃或简化

- Orca 的 Electron/TypeScript 桌面层、移动应用、云端账号/relay、Signal/推送、浏览器和大量外部集成形成了很大的依赖图。AgentD 目标是 Rust 单二进制、HTTP/WebSocket、本地或 Tailscale，保留 Host 边界即可。
- Orca 支持大量 provider-specific structured protocol、桌面窗口、远程 VM、WSL 和工作区内容同步。AgentD 只保留统一 adapter capability、PTY/pipe、MCP stdio 和 Git worktree。provider 特有功能只能在 adapter 边界内增加。
- Orca 的功能面包括移动通知、云端环境、很多设置页和多窗口布局。它们对“项目群 → 任务 → worktree → 审阅”并非必需，AgentD UI 不应复制这些层级。
- Orca 将大量编排、审批、记忆 provenance、自动整理和 routine 做成复杂的运行时。AgentD 先实现一个有界的 Journal、一个明确的 Needs you 和单一 coordinator scheduler，等状态机稳定后再扩大。
- AgentD 不应把 Orca 的 `SOUL.md`、`MEMORY.md` 语义照搬成隐式自动写盘。稳定 Soul、长期 Memory、run Journal、未决事实必须分层并可追溯。

### 1.3 OpenBot 的观察

OpenBot README 给出的事实很适合补齐 AgentD 的“Bot 群有灵魂”部分。

- **Proactivity 默认开启。** 用户在主聊天中描述计划后，Agent 可以在截止时间前提问、查事实或给草稿，更新会按紧急程度分组，私聊提醒和服务器/主题/注意力设置分开。这证明“用户发一句话后自动推进”是交互能力，不是另一个任务列表。
- **每个 Agent 拥有独立 session、conversation 和 local workspace。** 创建和编辑 Agent 由提示驱动，含 instruction、avatar 和保存前的 section review。AgentD 可借鉴角色卡片与版本化编辑，但继续把 SOUL/MEMORY 放在可选的 `.agentd/bots/`，不引入账号市场。
- **共享频道有一个 task owner、显式 delegation 和 shared history。** README 还列出 Stop、Resume、Reassign、Archive、Restore。AgentD 的 project chat 已可存消息，却没有 owner/recipient 投递状态和停止后的恢复策略，应增加最小的 mention/delivery/assignment 记录。
- **权限按 Agent/Provider 能力分级。** OpenBot README 说明默认会按用户账号运行 Agent，支持 Full、Workspace only、Ask first 等模式，并明确提示 provider CLI 的权限风险。AgentD 已有 scope，但还需要把 run 启动模式、工具 scope 和 Needs you 显示给用户。
- **多 provider 与 MCP 是现实需求。** OpenBot 支持 Codex App Server、Claude Code、Grok、OpenCode、Gemini、Cursor、Cline、ACP、自定义 endpoint，还提供可选 MCP。AgentD 不应追赶 provider 数量，而要让 `AgentAdapter` 正确利用已声明的 capability，并自动提供本 Run 的 `agentd mcp` 配置。
- **必须舍弃的部分。** OpenBot 同时包含云账号、移动端、市场/skills、嵌入式浏览器、Meet/Obsidian、远程 relay、浏览器和容器部署。这些与 AgentD 的本地/Tailscale、单二进制定位冲突，最多借鉴“proactive message → explicit attention gate”的交互原则。

### 1.4 T3 Code、Claude Squad、Vibe Kanban 横向对比

| 项目 | 真实亮点 | AgentD 取舍 |
| --- | --- | --- |
| T3 Code | `docs/user/thread-sidebar.md` 记录同一 checkout 的 thread、可选新 worktree、worktree 内新 thread、搜索/分组/snooze/settle，以及 PR 关联。`docs/user/remote-access.md` 记录 T3 Connect、一次性配对、LAN、Tailscale、权限 scope、跨机器继续和线程消息迁移。`source-control.md` 记录按 turn 的 Diff、逐行评论并回传 Agent。 | 借鉴 thread 与 run 的连续上下文、配对/重连、审阅反馈回 run。舍弃账户、手机、云 Connect、SSH runtime 下载、多源代码托管和复杂自动 settle。AgentD 用 Host-qualified snapshot、Tailscale 和明确的 retry/cleanup 即可。 |
| Claude Squad | README 的实际 pipeline 是 Prompt Engineer → Orchestrator → PM/PO → Specialist → QA/Reviewer → Result + Memory。目录有 `.claude/agents/` 中的 `orchestrator`、`technical-lead`、`qa-test-engineer`、`strategic-memory-manager`、`task-memory-manager`，还有 daily standup/knowledge update routine。它是角色和协议模板，README 明确没有项目数据或凭据。 | 借鉴角色职责、QA gate 和“Result + Memory”产物。不要把 14 个角色、routine、只针对 Claude Code 的配置复制进 AgentD，也不要把角色 prompt 当成运行时状态机。 |
| Vibe Kanban | README 明确列出 workspace 给 Agent branch、terminal、dev server，Diff 行评论、实时执行、10+ adapters、PR/merge。`monitoring-task-execution.mdx` 描述每个 task attempt 创建隔离 worktree、setup script、Agent、实时日志、follow-up 和 cleanup。`reviewing-code-changes.mdx` 说明多个行评论一次发送，Task 回到 In Progress。`new-task-attempts.mdx` 将一次 attempt 作为可换 provider/profile/base branch 的新会话。 | 借鉴 attempt/worktree 生命周期、setup/cleanup 明确化、行级 review feedback 和 follow-up。舍弃其 kanban/云部署、dev-server/browser preview、外部 PR 集成和 issue model，先把结果收敛到 AgentD 的 Task/Run/Artifact/Delivery。 |

### 1.5 结论

AgentD 下一阶段的核心不是增加更多 provider 或页面，而是把四个现有对象接成闭环：

```text
project chat/message
  → mention/delivery
  → persisted run intent
  → adapter launch + MCP
  → streaming output
  → review / Needs you
  → delivery decision
  → journal + memory proposal
```

闭环每一步都必须带 Host、Project、Task、Run、Bot 和稳定 request/event ID，且副作用可重试、可观测、可恢复。

## 2. AgentD v0.1 现状体检

### 2.1 状态机、并发与持久化

#### 已经正确的基础

- `crates/agentd-domain/src/model.rs` 的 `TaskStatus`、`DeliveryStatus`、`RunStatus`、`WorktreeStatus` 将 workflow 和 delivery 分开，符合 v0.1 的“一个 Task 两个状态”原则。`crates/agentd-storage/src/tasks.rs::dispatch_task` 在一个事务中检查项目、Bot、ready 状态、依赖完成和没有 active run，然后写入 dispatching Task、queued Run 和事件后再提交。这是正确的“先持久化意图，再做外部副作用”方向。
- `tasks.rs::transition_task`、`transition_delivery` 和 `runs.rs::update_run` 使用 expected version 做乐观并发检查。`helpers.rs::has_unfinished_dependencies_tx` 只把 completed/archived 依赖视为完成，`has_active_run_tx` 覆盖 queued/starting/running/waiting_user/cancel_requested。
- `crates/agentd-storage/src/runs.rs::recover_unsettled_runs` 在启动时将 starting/running/waiting_user 结算为 failed、cancel_requested 结算为 cancelled，并清空 process id。它没有假装可以恢复一个不存在的进程，符合“断线不等于停止”的安全底线，代价是用户必须明确 retry。
- `crates/agentd-server/src/worktrees.rs::create_worktree` 和 `schedule_and_provision` 先写 `Provisioning`/dispatch，再调用 Git 服务，失败时写 `RetainedWithError`。`agentd-worktrees` 通过 Git worktree remove 清理受管 worktree，没有使用未经授权的递归删除。

#### 需要优先修复的窗口

1. **单连接 SQLite 不能靠 WAL 解决锁竞争。** `crates/agentd-storage/src/database.rs::Database::open` 对连接设置 WAL、foreign keys，并用一个 `Mutex<Connection>` 包住整库，但没有 `PRAGMA busy_timeout`。`crates/agentd-storage/src/lib.rs` 的 `Database` 也没有连接池。WAL 可以改善读写并行，却不能消除 writer lock；HTTP、事件 persister、scheduler、memory 和 remote client 会在高并发时立即遇到 `database is locked`。应先设置明确的 5 秒 busy timeout，控制事务时长，并让锁错误可重试且带 request ID。短期不需要引入重量级数据库。
2. **命令 receipt 写得太晚。** `crates/agentd-server/src/commands.rs::commands` 先检查 `get_command_receipt`，然后 `execute_command`，最后才 `save_command_receipt`。如果进程在副作用完成后、receipt 写入前崩溃，同一个 request_id 重试会再次执行 `run.input`、`run.stop`、schedule 或其他命令。v0.1 的幂等约定因此只有正常路径幂等。应持久化 operation/intent，再由 reconciler 执行，并把 receipt、最终状态和外部引用写回同一条 operation。
3. **事件窗口和两套 replay 语义不一致。** `crates/agentd-storage/src/events.rs::EVENT_REPLAY_WINDOW` 是 1024，`append_event_tx` 会删除 `MAX(sequence)-window` 之前的事件。`event_page` 会在 cursor 超出 oldest/last 时返回 `snapshot_required`，这是正确边界。但 `crates/agentd-storage/src/events_store.rs::list_events_after` 被 `commands.rs` 的 `events.replay` 直接使用，没有同样的 floor 检查，客户端可能拿到不完整的“成功 replay”。应让所有 replay 走同一个 `EventCursor`，返回 `oldest_event_seq`、`last_event_seq` 和 `snapshot_required`。
4. **快照的恢复边界没有写成一个契约。** `events.rs::snapshot` 在一笔事务里读取 host/project/bot/task/run/worktree 和 last event seq，但 storage snapshot 本身不包含 task dependencies、messages、artifacts 等全部投影。Server 的 `build_snapshot` 额外补充了项目对象，客户端却没有一个版本化的“snapshot floor + projections included”声明。应在协议中固定 snapshot version、event floor、event ceiling、projection completeness，并对依赖、未读计数、run messages 明确是全量还是分页。
5. **外部副作用仍有 orphan 窗口。** `schedule_and_provision` 写 DB 后调用 worktree create。进程若在 Git 成功后、DB bind/update 前崩溃，可能留下真实 worktree 但记录仍是 provisioning 或 queued。`launch_run_with_diagnostics` 在 `Starting`/`Running` 更新和 PTY spawn 之间也存在窗口。`merge_task` 先调用 Git merge，随后才更新 delivery。应增加 operation phase、external_ref 和 startup recovery reconciliation，而不是把所有逻辑塞进一个不可回滚的事务。
6. **输出持久化失败被吞掉。** `crates/agentd-server/src/runs.rs` 的 output persister 在 `create_run_message` 失败时使用 `let _ = ...`。PTY 输出环形缓冲只有 256 KiB，重连后如果 DB 写入失败，消息和 terminal cursor 可能无法补回。应将持久化失败写成 run error/event，保留未确认的 output sequence，直到成功或明确标记丢失。

### 2.2 Linux 与 Windows `x86_64` 执行层

#### 子进程树

- `crates/agentd-execution/src/manager.rs::spawn_with_env_redacted` 在 Unix 设置 `process_group(0)`。`lifecycle.rs::force_kill_process` 用 `kill(-pid, SIGKILL)` 清理 Unix process group，这对 Linux 的 shell → provider → tool 子树有效。
- 同一个 `force_kill_process` 在非 Unix 是 no-op。Windows pipe 子进程没有 Job Object，PTY 路径依赖 `portable_pty::ChildKiller`，未建立“Job Object + KILL_ON_JOB_CLOSE + descendants”保证。ConPTY 还需要 manager 中固定写入 `\\x1b[1;1R` 以解除 cursor position request，说明启动和排空已经有平台专用 workaround，但没有统一的退出契约。
- `lifecycle.rs::stop_process` 先等待 child_reaped 最多 5 秒，再 force stop，随后 drain output 2 秒。Windows 需要将 Job close、ConPTY 输入输出关闭、子孙退出、reader drain 组成一个可测试阶段，否则 provider 退出而 shell/dev server 仍存活。

#### Git 和路径

- `crates/agentd-worktrees/src/manager.rs::run_git` 使用 `Command::new("git").args(["-C", directory]).args(args).output().await`，没有超时、取消 token 或进程树清理。fetch、status、merge、push 在凭据弹窗、文件锁或损坏仓库时会无限等待。`push` 虽有最多 5 次重试，却没有单次或总超时。
- `candidate_path`、`normalize_worktree_path` 会做词法归一、处理 Windows `\\\\?\\` 前缀并 canonicalize parent，路径穿越防护方向正确。但 Windows NTFS 路径不区分大小写，当前比较没有 case-fold key；同一 worktree 可能以大小写不同的输入被看作两个目录。长路径、保留设备名、反斜杠、junction/symlink、文件锁和杀毒软件占用都需要测试。
- Git 子进程应固定 `GIT_TERMINAL_PROMPT=0`、不继承不必要的代理/凭据提示，设置可控的 `LC_ALL` 或 Windows equivalent，区分普通 Git 30 秒、merge 2 分钟和 push 5 分钟的超时，并在超时后终止完整进程树。

### 2.3 Bot 群、Soul、Memory 和 Coordinator/Worker 缺口

当前实现已经有可用的素材，却没有把它们组成“活的群”。

- `crates/agentd-storage/src/database.rs` 的 `bots` 表保存 `soul_markdown`、`memory_markdown`，`bot_memory.rs` 提供版本化的 soul/memory 更新、`append_bot_memory_fact` 和 topic notes CRUD/search。`README.md` 也明确描述 `.agentd/bots/<role>/SOUL.md`、`MEMORY.md`、notes 和注入上限。
- `crates/agentd-storage/src/messages.rs::create_message`、`create_run_message` 和 `insert_message_tx` 会保存 project/run message、recipient bot、source sequence 并写 `message.created` event。它们没有解析 `@bot`，也没有 message delivery、wake、unread recipient 或“已被某 Run 消费”的状态。
- `crates/agentd-orchestration/src/scheduler.rs::CoordinatorScheduler::schedule_project` 只扫描 ready Task、解释 blocked reason、调用 atomic `dispatch_task`。调度器不因 chat mention 自动创建/唤醒 Run，也不负责运行结束后的 memory/Journaling。
- `crates/agentd-orchestration/src/tools.rs` 已提供 `message.send`、`bot.soul.*`、`bot.memory.*`、任务和 schedule 工具，且按 coordinator/worker scope 限权。`message.send` 只是调用 storage，无法表达“请某 Bot 在某 Task 的 worktree 继续处理”。
- `runs.rs::reconcile_run` 在进程结束后将 Run 变成 completed/failed/cancelled、Task 变成 review/failed、Worktree 变成 review/retained。它没有生成 result summary、候选记忆、Journal 或 Needs you，delivery 也不会自动形成可审阅的 proposal。
- v0.1 的 `waiting_user` 只有状态名和普通消息，没有 question/options/answerer/expiry/revision。Agent 无法可靠地表达“需要人选择 A/B”，UI 也无法让用户区分普通聊天和阻塞决策。

必须形成以下最小闭环：

```text
用户或 Bot @mention
  → 解析并写入 message_delivery
  → 若策略允许，创建/恢复唯一 active Run
  → Worker 读取 Soul、主 Memory、topic notes 和消息上下文
  → Run 完成生成 summary、changed files、tests、memory proposals
  → review 或 needs_you 门禁
  → 人/Coordinator 决策 delivery 与候选记忆
```

自动提炼必须是候选 proposal，不得把未审阅模型文本直接写入稳定 `MEMORY.md`。

### 2.4 Agent Adapter 与 MCP 的实际顺手度

`crates/agentd-adapters/src/capabilities.rs` 已经声明了各 provider 的能力和参数方式。Codex、Claude、OpenCode、Agy 分别有 interactive/noninteractive 的 positional 或 flag 参数，Custom 也有 stdin/PTY 选项。`adapter.rs::build_launch_plan` 和 `apply_prompt_delivery` 能根据能力选择 Provider CLI 或 PTY stdin，并支持 preflight/path resolution。

问题在于 `crates/agentd-server/src/runs.rs::launch_agent_run` 强制 `.with_launch_mode(InteractivePty).with_prompt_delivery(PromptDelivery::PtyStdin).with_preflight_probe(true).with_resolve_program_path(true)`。因此 capability 中为 Claude `-p`、OpenCode `--prompt`、Agy `--print` 准备的 native 参数没有用于当前 `start-agent`，初始 prompt 可能在 TUI 尚未 ready 时直接写 stdin。没有 provider-specific readiness handshake、初始 prompt ack 或“启动后发送一次”的明确状态。

`runs.rs::run_mcp_config` 已能构造 `agentd mcp --project-id ... --role ... --bot-id ... --scope ...` 的 JSON 配置，且不把 token 放进配置。但它是单独的 GET 接口，不会自动挂载到 Codex/Claude/OpenCode 的 native MCP 配置，也没有在 launch plan 中返回“已挂载/需手动挂载”的结果。应在 adapter capability 中声明 MCP 安装方式，默认把本 Run 的 scoped stdio server 以 provider 原生参数或临时配置挂上，退出时清理，失败则让用户看到明确的 Needs you/launch warning。

### 2.5 Web UI 的高频流和减负点

静态页面和脚本的事实如下。

- `crates/agentd-server/static/index.html` 的 rail 同时放 Project、Bots、Run、chat、events；项目页又包含 merge policy、project tools、Bots、tasks、coordinator schedule、worktree、run、artifact、diff、files、chat 和 terminal。功能覆盖完整，但首次进入需要用户理解很多内部对象。
- `static/app.js` 保存 host URL/token 到 localStorage，提供 pair invitation、host summary、adapter probe、project state reset 和大量独立 request。没有一个从“创建项目”到“运行第一项任务”的单一向导，也没有在消息 mention 后自动显示“已唤醒哪个 Bot”。
- `static/chat-state.js` 维护消息分页、schedule summary、Soul/MEMORY 表单和 worktree diff summary。当前 UI 把聊天、任务表单、terminal、Diff、Memory 分在多个 panel，用户往往要手动创建 Bot、创建 Task、schedule、创建/打开 Run、再切 terminal 和 diff。
- 事件 WebSocket `crates/agentd-server/src/task_events.rs::stream_events` 能在 cursor 过旧时发送 `events.snapshot_required`，但前端仍需要自己重连和重建。Terminal WebSocket 在 broadcast lag 时返回 error，不会从 output cursor 自动 resync。

建议把默认页面减为三栏：左侧 Project/Bot 群和未决计数，中间“对话 + 当前任务时间线”，右侧按需打开 Diff/Files/Terminal/Memory。主按钮只保留“新建任务”“运行/继续”“请求审阅”“批准/拒绝/合并”。高级 scope、adapter、schedule、raw MCP 放进折叠设置。


## 3. v0.2 核心改进方案

### 3.1 数据模型增量

所有新表必须包含 `host_id`、稳定 UUID、`created_at`、`updated_at` 或等价版本字段，并在写入时校验项目归属。迁移保持向后兼容，新列允许旧客户端忽略。

#### A. Operation 和副作用收敛

增加 `operations` 表，建议字段如下。

```text
id, request_id, host_id, project_id, task_id, run_id,
kind, phase, intent_json, external_ref, attempt,
status(pending/running/succeeded/failed/needs_reconcile),
error_code, created_at, updated_at, last_heartbeat
```

`request_id` 唯一。HTTP/remote command 先在事务中插入 operation、command receipt intent 和领域状态，再由 worker 执行 Git/process side effect。成功、失败和 startup reconciliation 都更新同一 operation。重复 request_id 返回同一 operation/result，不再重复 spawn、stop、merge 或 provision。

#### B. Mention 和 delivery

增加 `message_mentions` 和 `message_deliveries`，或等价的单表实现。

```text
message_mentions(message_id, bot_id, syntax, ordinal)
message_deliveries(id, message_id, bot_id, task_id, policy,
                   status(pending/accepted/ignored/running/done/failed),
                   run_id, request_id, error, created_at, updated_at)
```

唯一键是 `(message_id, bot_id, task_id, policy)` 或派生 delivery id。解析只识别当前项目中存在的 Bot，未知 mention 仍作为普通文本。`wake_policy` 至少支持 `never`、`when_idle`、`create_task`，默认 `when_idle`。当目标 Bot 已有 active Run 时，delivery 进入 pending，不创建第二个普通 Run。

#### C. Needs you 决策

增加 `human_decisions`。

```text
id, project_id, task_id, run_id, bot_id,
question, options_json, default_option, state(pending/answered/expired/cancelled),
answer, answered_by, expected_version, created_at, answered_at
```

Run 进入 `waiting_user` 时必须关联 decision id。answer 使用 expected version，重复提交返回原答案。普通聊天消息和 Needs you 视觉上分离，敏感值不能进入 question/options、事件或错误字符串。

#### D. Run Journal 和记忆 proposal

增加 `run_journal_entries` 与 `memory_proposals`，字段至少包含 run/task/bot、summary、facts、tests、changed_paths、source_sequence range、provider instance、created_by、state(suggested/accepted/rejected/superseded) 和 content hash。Run 结束只生成 proposal。接受 proposal 时调用现有 `update_bot_memory`/`append_bot_memory_fact` 的版本检查，并把 provenance 指向该 Run；稳定 Soul 不由自动提炼修改。

#### E. 快照和平台身份

- `events_meta` 保存 `oldest_event_seq`、`last_snapshot_seq`、retention policy。
- `worktrees` 增加 canonical path、case-folded identity key 和 path format，避免 Windows 大小写别名。
- `bot_runs` 增加 launch plan digest、adapter capability digest、process tree identity、mcp config digest 和 `last_output_sequence`，便于恢复和诊断。
- 依赖关系必须作为 snapshot projection 明确返回，而不是只存在 SQL 表中。

### 3.2 Protocol v1 的向后兼容增量

协议仍是 `protocol_version = 1`。新增字段全部 optional，旧客户端忽略未知字段。删除字段或改变枚举含义需要另一个协议版本。

1. `ConnectRequest/Response` 增加 `snapshot_seq`、`oldest_event_seq`、`capabilities[]`。服务端在 replay 前返回 cursor floor/ceiling。
2. `events.replay` 与 HTTP `/api/v1/events` 共享一个响应形状，至少包含 `events`、`oldest_event_seq`、`last_event_seq`、`snapshot_required`、`snapshot_reason`。任何 cursor 低于 floor、高于 ceiling 或格式非法都不能返回“空成功”。
3. `SnapshotResponse` 增加 `snapshot_version`、`snapshot_seq`、`event_floor`、`projection_flags`，并把 task dependencies、Needs you、pending deliveries、unread counts 的覆盖范围写清楚。大消息和 artifact 仍用分页接口，不把无限内容塞进 snapshot。
4. `message.created` 增加可选 `mentions[]`、`delivery_ids[]`、`wake_policy`、`correlation_id`。旧客户端仍按普通消息显示。
5. 所有新 event 增加可选 `operation_id`、`causation_id`、`correlation_id`、`host_id`。这些字段只包含 ID，不包含 secret、绝对路径或完整 prompt。
6. `run.start-agent`/launch plan 增加 `prompt_delivery`、`ready_signal`、`mcp_mount`、`command_digest` 和 `warnings[]`。旧客户端看不懂时仍可使用已有 start API，但服务端必须保留安全 fallback。
7. 增加可选接口 `POST /api/v1/runs/{run_id}/decisions/{id}`、`GET /api/v1/runs/{run_id}/journal`、`POST /api/v1/memory-proposals/{id}/accept|reject`、`GET /api/v1/messages/{id}/deliveries`。接口返回 409 时包含 expected/current version，不返回 secret。
8. `CommandResponse` 继续表示“意图已持久化”，新增 `operation_id` 和 `accepted_at`。不把 Agent 已启动、Git 已完成或 merge 已成功误报为 command ack。

### 3.3 SQLite 与事件实现

- `Database::open` 执行 `PRAGMA busy_timeout=5000`，继续使用 WAL 和 foreign keys。把长查询拆成短事务，写入失败按 SQLite busy/locked 做有限指数退避，不能无限重试。
- 保留单二进制和 SQLite，不急于引入服务型数据库。若 profiling 证明单 Mutex 成为瓶颈，再将读连接和写连接分开，先保持事务 API 不变。
- event append、operation intent、command receipt 和关键领域更新在同一事务内完成。事件 retention 不在每个 append 中做不可控的大删除，可在短事务或后台维护中按 floor 清理。
- storage 与 server 只暴露一个 `event_page(after)`，`events.replay` 不能绕过 floor。测试要覆盖空库、刚过 floor、after=last、after>last、重连 snapshot 后继续 replay。

### 3.4 跨平台执行加固

#### Linux

保持 process group 方案，优先 `setsid`/group id，stop 时先发 TERM/adapter stop，再在 deadline 后 kill group。记录 group id 和 child reaped；PTY 和 pipe 使用同一套 operation/reconciler。

#### Windows

- 每个 Run 的 root process 进入 Windows Job Object，设置 kill-on-job-close，记录 Job/process id。停止时先请求 provider graceful stop，再关闭 stdin/ConPTY，超时关闭 Job，等待 descendants exit 和 output drain。
- `portable_pty` 的 ConPTY workaround 必须封装成 Windows adapter helper，并增加真实 Windows runner 测试，验证 provider 启动、输入、resize、Ctrl-C、子孙进程、退出排空和重复 stop。
- 所有路径比较使用 canonical path + case-folded identity key，保留原始显示路径。开启 long path 场景、UNC/`\\\\?\\`、junction、大小写别名、锁文件和路径越界测试。

#### Git 超时和文件锁

封装 `run_git` 为可取消的 `GitOperation`，默认 status/diff 30 秒、worktree create 2 分钟、merge 2 分钟、push 5 分钟，可按 operation 覆盖。超时后清理进程树并生成可重试 error code。设置 `GIT_TERMINAL_PROMPT=0`，不要让凭据窗口无限阻塞。删除/rename 遇到 Windows sharing violation 时只做有界退避并显示 Needs you，不做递归强删。

### 3.5 Adapter、MCP 和启动顺序

1. `AgentLaunchPlan` 先由 adapter 根据 provider capabilities、interactive/noninteractive、工作目录和任务上下文生成。Codex/Claude/OpenCode/Agy 使用已声明的 native positional/flag 参数，只有 provider 明确要求时才使用 PTY stdin。
2. Interactive PTY 采用 `spawned → waiting_ready → ready → prompt_sent` 状态。ready 可以来自 adapter 的稳定输出 marker、首个 prompt 识别或配置的短 deadline；deadline 到期只能走显式 fallback，并在 run warning 中说明。
3. MCP 自动挂载为 adapter capability。优先使用 provider 原生 MCP config/CLI 参数，回退到受控的 stdio launch descriptor。descriptor 只带 project/run/bot/scope ID，不含 Bearer token、secret 或 Host 绝对路径。进程结束时清理临时文件。
4. `run_mcp_config` 继续作为手动/远程兼容接口，但 launch plan 必须告诉 UI 是否已挂载、挂载失败原因和用户可复制的无 secret 配置。
5. adapter preflight 应区分“二进制不存在”“版本不兼容”“无权限”“MCP mount failed”“PTY ready timeout”。这些错误进入 Run event 和 Needs you，而不是只出现在日志。

### 3.6 Bot 活跃闭环

- `message.created` 后先解析 mention 并事务性创建 delivery。只对 `when_idle` 且 dependency/permission 满足的 Bot 自动 schedule。`@coordinator` 可以创建 Task，但不能绕过 project/task scope。
- 每个 delivery 最多绑定一个普通 active Run。retry 使用同一个 delivery id 创建新的 attempt/run，保留旧 Run，不重复消费原消息。
- 每个 Run prompt 组装顺序固定为 system prompt、Soul、主 Memory、请求的 topic notes、Task、近期相关消息和 delivery context。输入大小有界，绝不把整段无限历史塞入 provider。
- Run 完成时生成结构化 summary、测试结果、changed paths、artifact links 和 memory proposal。Task 进入 review 或 failed，delivery status 由用户/Coordinator 决定。
- Agent 需要选择时调用 `run.request_input` 创建 Needs you，只有授权用户或 coordinator 可回答。回答以 event 和 run message 回写，Run 可恢复；丢失连接不自动回答或停止。

### 3.7 Web UI 减负方案

默认入口是一条可完成闭环的 project home。

1. **开始卡片**：选择 Project、Bot role、任务描述和隔离 worktree，一次提交创建 Task + delivery + schedule。高级 base branch、adapter、scope 放到展开项。
2. **群聊时间线**：消息行显示发送者、mention、delivery 状态、当前 Run、未读和“继续/停止/重派”。自动唤醒显示为事件卡片，避免用户猜测 Bot 是否看到消息。
3. **Run 面板**：同一时间线内折叠 agent message、tool/output、测试和 artifact。右侧 tabs 按需显示 Diff、Files、Terminal、Memory proposal，保留 raw terminal 作为 escape hatch。
4. **Needs you 固定入口**：顶部显示待决策数。卡片呈现问题、有限选项、影响的 Task/Run 和 revision，回答后回到相同 Run，不用用户在聊天中寻找暗号。
5. **Review/Delivery**：完成后默认打开变更摘要、测试状态、Diff 行评论和 delivery policy。批准、请求修改、拒绝、合并、保留 worktree 是同一组动作，merge 前仍二次校验版本、活动 Run、分支和 dirty 状态。
6. **Host 卡片**：Host 切换只展示 host id、在线/最后心跳、项目数、active Run 数、Needs you 数。切换 Host 后强制加载 Host-qualified snapshot，绝不沿用另一台机器的本地路径。

## 4. 可直接并行调度的 Track 拆单计划

约束是每波最多 3 个 Track，Track 文件边界互不重叠，Linux 和 Windows `x86_64` CI 都必须绿。每个 Track 都先写 focused tests，再扩大实现。下列路径是未来实现的边界，不是本次文档变更的边界。

### Wave 1：基础运行时，最多并行 3 个

| Track | 目标与接口 | 文件边界 | 跨平台注意点 | 验收标准 |
| --- | --- | --- | --- | --- |
| 1. Storage operation/event floor | 增加 `operations`、delivery/decision/journal migration，`busy_timeout`，统一 `event_page`/replay，snapshot floor/projection flags。 | 只改 `crates/agentd-storage/src/**` 及 storage migration/fixture 文件；不得改 protocol、server、static。 | SQLite WAL、busy/locked 有界退避；路径字段保存原始与 case-fold key。 | 单元测试覆盖 duplicate request、事务回滚、并发 busy、event floor、snapshot 后 replay、依赖快照、Windows path identity fixture。 |
| 2. Process tree 与 Git 执行 | 封装 operation-aware process stop、Windows Job Object/ConPTY drain、Git timeout/cancellation/path identity。 | 只改 `crates/agentd-execution/src/**`、`crates/agentd-worktrees/src/**` 及各自测试。 | Linux group kill；Windows Job Object descendant kill、UNC/long path、sharing violation；不得改 server launch。 | Linux/Windows 都通过 spawn/stop/repeated stop/child descendant/drain；Git timeout、merge/push cancellation、path traversal 和 case alias 测试。 |
| 3. Adapter/MCP launch plan | 让 adapter 使用 native CLI args，加入 ready handshake、MCP mount descriptor、launch warnings 和 plan digest。 | 只改 `crates/agentd-adapters/src/**`、`crates/agentd-server/src/runs.rs`、`crates/agentd/src/mcp.rs`；不得改 storage/protocol/static。 | Codex、Claude、OpenCode、Agy 的 Windows executable resolution 和 PTY fallback 各测一次。 | fake provider 测试确认 command/args、prompt delivery、ready timeout、MCP scope 无 secret；真实 CLI smoke 为 opt-in。 |

### Wave 2：领域、协议和服务，最多并行 3 个

| Track | 目标与接口 | 文件边界 | 跨平台注意点 | 验收标准 |
| --- | --- | --- | --- | --- |
| 4. Bot 群与 Coordinator 闭环 | mention parser、delivery dispatcher、Needs you、run summary/memory proposal、Coordinator policy。 | 只改 `crates/agentd-domain/src/**`、`crates/agentd-orchestration/src/**` 及 orchestration fixture；不得改 storage migration、server、protocol。通过 storage trait/已有 API 接入。 | wake/retry 不依赖本地 timer；host-qualified ID 贯穿 dispatch。 | mention 去重、已有 active run、dependency blocked、Needs you answer/revision、run completion proposal 和 retry 状态机测试。 |
| 5. Protocol 与 remote replay | v1 optional fields、capabilities、snapshot floor、operations、delivery/decision/journal endpoints 的类型和客户端封装。 | 只改 `crates/agentd-protocol/src/**`、`crates/agentd-remote/src/**` 及协议 fixture；不得改 server handlers/static。 | Windows 客户端 URL/path 仅处理 Host-qualified opaque id，不拼接本机路径。 | golden JSON 向后兼容、未知字段忽略、snapshot_required、command ack semantics、remote reconnect/retry tests。 |
| 6. Server side-effect/reconciliation API | 将 command receipt 接到 operation、worktree/run merge provision reconciliation、事件/terminal lag resync、权限和 scope。 | 只改 `crates/agentd-server/src/{commands.rs,worktrees.rs,task_events.rs,terminal.rs,common.rs,state.rs,router.rs}` 及 server API tests；不改 `runs.rs`（Track 3 独占）和 static。 | Git/process platform behavior 通过 Track 2 trait；server 不直接调用 Windows API。 | crash-window integration tests、duplicate request、orphan worktree reconcile、merge retry、event/terminal reconnect、scope denial。 |

### Wave 3：交互和质量，最多并行 2 个

| Track | 目标与接口 | 文件边界 | 跨平台注意点 | 验收标准 |
| --- | --- | --- | --- | --- |
| 7. 高频 Web UI | 项目开始卡片、群聊 mention/delivery、Run timeline、Needs you、Diff/Memory proposal、Host card。 | 只改 `crates/agentd-server/static/**`；不得改 Rust API、protocol 或 docs/v0.1。 | UI 不根据 OS 猜路径，所有路径由 Host API 返回；浏览器 reconnect 后按 snapshot/event 恢复。 | Playwright/静态集成覆盖建项目→Bot→任务→运行→对话→Diff→Needs you→批准/保留；断线/旧 cursor 重建。 |
| 8. 双平台 CI 与端到端验收 | 将关键状态机、真实 Git worktree、fake provider、remote reconnect 纳入 CI，发布 Linux/Windows x86_64 artifacts。 | 只改 `.github/workflows/**`、`tests/**` 和独立 e2e harness；不得改 crates/src、static、协议文档。 | CI matrix 明确 `ubuntu-latest` 与 `windows-latest`，Windows 使用 PowerShell、长路径和 Job Object 测试；网络服务测试 opt-in。 | `cargo fmt --all -- --check`、`cargo check --workspace`、`cargo test --workspace`、Linux/Windows e2e 全绿；失败用例有 artifact/log，不允许静默跳过。 |

### 波次依赖和合并纪律

- Wave 1 先提供稳定 storage/process/adapter trait。每个 Track 只提交自己的目录，最多 3 个 Track 并行。
- Wave 2 使用 Wave 1 已合并的接口。Track 4 不直接修改 storage，Track 5 不直接修改 server，Track 6 不碰 `runs.rs`，这样可以避免最容易发生的 migration、launch 和 router 冲突。
- Wave 3 只能使用已发布的 API/protocol。UI 不通过本地文件猜 Host 状态，CI 不在源码中夹带修复。
- 每波合并前都运行三项质量门：`cargo fmt --all -- --check`、`cargo check --workspace`、`cargo test --workspace`。新增 protocol/path/task-state 的 Track 还要运行 focused tests，覆盖有效/非法 transition、dependency、duplicate request、retry、cancel、reconnect replay。
- 任何新增 wire message、持久化字段、路径布局或任务 transition 都必须在对应实现 PR 中同时更新设计文档。此次 v0.2 只记录方案，没有修改 v0.1 或任何实现文件。

## 5. 最终判断

AgentD v0.1 的骨架已经具备项目、Bot、Task、Run、Worktree、MCP、事件和远程协议的可运行形态。当前最影响“轻量且顺手”的问题不是缺少页面，而是四个一致性断点：命令 intent 与外部副作用之间没有 operation 收敛，Windows 进程树和 Git 超时没有同等级保证，消息没有唤醒 Bot 的 delivery 闭环，Run 结束没有 Journal/Memory proposal/Needs you 门禁。

v0.2 应优先修复这些断点，再优化 UI。借鉴 Orca 的 Journal、mention、worktree/recovery 和 Needs you，借鉴 OpenBot 的 proactive/shared-channel/permission 体验，借鉴 T3 Code 的 thread/remote/review，借鉴 Claude Squad 的角色与 QA pipeline，借鉴 Vibe Kanban 的 task attempt/worktree/review 流程，同时坚守 Rust 单二进制、Host 归属、本地/Tailscale、无云中继、无插件市场和无外部 issue tracker 强耦合的边界。

