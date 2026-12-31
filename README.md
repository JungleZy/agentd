# AgentD

AgentD 是一个轻量的 Rust coding-agent 项目服务。项目以 Bot 群为组织单位，任务以 Git
worktree 隔离，Host 负责拥有文件、进程、凭据和 Agent session。

## 当前状态

当前实现包含：

- Rust workspace，支持 Linux `x86_64` 和 Windows `x86_64`
- Host、Project、Bot、Task、Run、Worktree、Artifact、Message、Event 的领域模型基础
- SQLite 持久化和迁移
- Task 状态转移校验
- 本地 HTTP API
- 基础事件记录
- Codex、Claude Code、OpenCode、Agy 的数据模型枚举
- 通用 CLI 子进程的启动、输入、输出和停止
- Codex、Claude Code、OpenCode、Agy 和 Custom 的基础 Agent adapter
- portable-pty PTY 启动、输入、输出和窗口调整
- Git worktree 的创建、状态读取、删除、活动 Run 保护和状态联动
- 进程退出后的 Run 结算和 worktree 状态恢复
- 一次性配对、Bearer refresh token 认证和 scope 检查
- 事件 WebSocket 重放、snapshot_required 和 PTY 终端 WebSocket
- `agentd-remote` Rust 远程客户端库
- 项目根目录约束的文件读写、目录列表和哈希冲突检测
- Artifact 的认证上传、下载、项目内导入和事件审计
- 项目编排、任务依赖检查和 Coordinator Bot 调度
- Bot Soul、主 Memory、按主题 Memory Notes 及有界搜索 API
- `start-agent` 自动把 Bot 的 system prompt、Soul 和 Memory 注入 Agent 上下文
- 内置 Web UI，串联项目、Bot、任务、文件浏览器、事件和远程 Host

远程客户端提供 `RemoteClient::pair` 和 `RemoteClient::pair_with_scopes`。后者可以在邀请允许的
范围内主动缩小本次交换的权限集合。配对得到 `file:read` 和 `file:write` 后，可以使用
`list_artifacts`、`list_artifacts_page`、`upload_artifact`、`download_artifact` 和 `import_artifact`
完成远程交付物流程。
`delete_artifact` 可以撤销并删除 Host 上的 Artifact。`RemoteClient::merge_task` 可以在远程
Host 上执行已批准 Task 的 Worktree 交付，并返回合并 commit。目标分支为受保护分支时使用
`merge_task_with_options(..., true)` 显式确认。
大文件可以使用 `upload_artifact_resumable`，文件流可以使用
`upload_artifact_resumable_reader`，断线后通过 `resume_artifact_upload` 或
`resume_artifact_upload_reader` 从服务端偏移继续。

`RemoteClient` 还提供 `get_bot_soul`、`update_bot_soul`、`get_bot_memory`、
`update_bot_memory`、`append_bot_memory_fact`、`list_bot_memory_notes`、
`search_bot_memory`、`get_bot_memory_note`、`upsert_bot_memory_note` 和
`delete_bot_memory_note`。写入请求带 `expected_version`，版本不匹配时服务返回 HTTP 409。

`/api/v1/runs/{run_id}/start` 当前接收显式 command 和 args，只适合本机开发验证。正式远程
接口应由 Agent adapter 根据 Bot 配置和权限生成命令。

## 构建和运行

需要 Rust 1.82 或更新版本。CI 和 GitHub Release 固定产出 Linux `x86_64-unknown-linux-gnu`
与 Windows `x86_64-pc-windows-msvc` 两个目标。

### Linux x86_64

```bash
rustup target add x86_64-unknown-linux-gnu
cargo build --locked --release --target x86_64-unknown-linux-gnu -p agentd
./target/x86_64-unknown-linux-gnu/release/agentd serve
```

### Windows x86_64

在 PowerShell 中执行：

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --locked --release --target x86_64-pc-windows-msvc -p agentd
.\target\x86_64-pc-windows-msvc\release\agentd.exe serve
```

`agentd serve` 默认监听 `127.0.0.1:8732`。可以通过 `--bind` 或 `--data-dir` 覆盖监听地址和
状态目录，`AGENTD_DATA_DIR` 也可以作为 `--data-dir` 的环境变量。开发时也可以直接运行
`cargo run -p agentd -- serve`。

### 默认配置和状态目录

| 平台 | 配置目录 | 状态目录和数据库 | Artifact 目录 |
| --- | --- | --- | --- |
| Linux x86_64 | `$XDG_CONFIG_HOME/agentd`，未设置时 `~/.config/agentd` | `$XDG_STATE_HOME/agentd`，未设置时 `~/.local/state/agentd`，数据库为 `agentd.sqlite3` | `<状态目录>/artifacts` |
| Windows x86_64 | `%APPDATA%\\agentd`，未设置时 `%USERPROFILE%\\.agentd` | `%LOCALAPPDATA%\\agentd`，未设置时 `%USERPROFILE%\\.agentd`，数据库为 `agentd.sqlite3` | `%LOCALAPPDATA%\\agentd\\artifacts`，不可用时 `%USERPROFILE%\\.agentd\\artifacts` |

配置目录保存非敏感的 `hosts.toml`。状态目录保存数据库、日志、会话、worktree、staging、
Artifact 和 `secrets/`。不要把 token、密码或 session 日志写入项目 checkout。

### GitHub Release 构建

向仓库推送 `v*` 标签，或手动运行 Release workflow，会在 `ubuntu-latest` 和 `windows-latest`
分别构建 `agentd`。工作流上传带 SHA-256 校验文件的以下资产：

```text
agentd-x86_64-unknown-linux-gnu
agentd-x86_64-unknown-linux-gnu.sha256
agentd-x86_64-pc-windows-msvc.exe
agentd-x86_64-pc-windows-msvc.exe.sha256
```

## `agentd` CLI 速查

以下命令都可以在 Release 二进制所在目录运行。路径参数支持绝对路径和相对路径。

| 命令 | 用途和常用参数 |
| --- | --- |
| `agentd serve [--bind HOST:PORT] [--data-dir DIR]` | 启动本机 Host、HTTP API、Web UI 和 WebSocket。默认监听 `127.0.0.1:8732`。 |
| `agentd probe [--json] [--skip-version]` | 探测 Codex、Claude Code、OpenCode、Agy 和 Custom adapter。`--skip-version` 只检查可执行文件和能力。 |
| `agentd doctor [--data-dir DIR] [--config-dir DIR] [--skip-version] [--json]` | 检查数据目录、SQLite、hosts.toml、secrets 权限、Git 和五类 Agent CLI。存在 fail 时返回非零退出码。 |
| `agentd status [--url URL] [--json]` | 读取 Host 的 health 和 hello 信息。默认 URL 为 `http://127.0.0.1:8732`。 |
| `agentd config validate PROJECT_ROOT [--json]` | 校验 `.agentd/project.toml` 和 `.agentd/bots/` 中的配置、Soul 与主 Memory。 |
| `agentd hosts list [--json] [--config-dir DIR]` | 列出本机 `hosts.toml` 中的远程 Host 别名。 |
| `agentd hosts add --name NAME --url URL [--host-id ID] [--label LABEL] [--credential-ref NAME]` | 新增远程 Host。`--label` 可重复，`--credential-ref` 只保存 secret 名称。 |
| `agentd hosts remove ALIAS [--config-dir DIR]` | 移除远程 Host 别名。 |
| `agentd secrets list [--json] [--data-dir DIR]` | 只列出 secret 名称，不输出值。 |
| `agentd secrets set NAME --from-stdin [--data-dir DIR]` | 从标准输入写入或替换用户私有 secret 文件。 |
| `agentd secrets delete NAME [--data-dir DIR]` | 删除用户私有 secret。 |
| `agentd pair create --client-name NAME [--url URL] [--scope SCOPE ...] [--json]` | 通过本机 loopback Host 生成一次性配对邀请。 |
| `agentd pair exchange INVITATION_URL --name HOST_ALIAS [--client-name NAME] [--scope SCOPE ...] [--credential-ref REF] [--config-dir DIR] [--data-dir DIR] [--json]` | 消费邀请，把 refresh token 保存到私有 secrets，并把远程 Host 元数据写入 `hosts.toml`。 |
| `agentd remote probe HOST_ALIAS [--skip-version] [--config-dir DIR] [--data-dir DIR] [--json]` | 使用已保存的 Host 凭据探测远程 Host 上的五类 Agent adapter。 |
| `agentd remote connect HOST_ALIAS [--after SEQ] [--config-dir DIR] [--data-dir DIR] [--json]` | 验证远程 Host 连接，并显示 host ID、授权 scope、能力和事件重放状态。 |
| `agentd remote projects HOST_ALIAS [--config-dir DIR] [--data-dir DIR] [--json]` | 列出远程项目以及每个项目的 Bot、Task 数量。 |
| `agentd remote schedule HOST_ALIAS --project-id UUID --coordinator-bot-id UUID [--config-dir DIR] [--data-dir DIR] [--json]` | 在远程 Host 原子调度 Coordinator，显示已 dispatch 和 blocked 的任务。 |
| `agentd remote project-policy HOST_ALIAS --project-id UUID --policy manual\|auto_after_tests\|auto_after_review\|coordinator_decides --expected-version N [--config-dir DIR] [--data-dir DIR] [--json]` | 使用版本检查更新远程项目合并策略。 |
| `agentd remote task-policy HOST_ALIAS --task-id UUID --expected-version N (--policy POLICY\|--clear) [--config-dir DIR] [--data-dir DIR] [--json]` | 使用版本检查更新或清除远程任务的合并策略覆盖。 |
| `agentd remote worktree-root HOST_ALIAS --project-id UUID --expected-version N (--path ABS_PATH\|--clear) [--config-dir DIR] [--data-dir DIR] [--json]` | 使用版本检查设置或清除远程项目的 Worktree 根目录。 |
| `agentd remote outbox HOST_ALIAS [--status pending\|processing\|completed\|failed] [--limit N] [--config-dir DIR] [--data-dir DIR] [--json]` | 列出远程 Host 的持久化 Outbox effect，可按状态过滤。 |
| `agentd remote delivery list HOST_ALIAS --project-id UUID [--message-id UUID] [--task-id UUID] [--json]` | 列出项目范围内的消息交付，只输出 ID、状态、尝试次数和版本等安全元数据。 |
| `agentd remote delivery create HOST_ALIAS --project-id UUID --message-id UUID --request-id UUID [--bot-id UUID] [--task-id UUID] [--json]` | 使用 caller request ID 幂等创建消息交付。 |
| `agentd remote delivery transition HOST_ALIAS --delivery-id UUID --status pending\|accepted\|ignored\|running\|done\|failed --expected-version N --request-id UUID [--run-id UUID] [--json]` | 使用 caller request ID 和 expected version 转移交付状态。 |
| `agentd remote delivery bind-run HOST_ALIAS --delivery-id UUID --run-id UUID --expected-version N --request-id UUID [--json]` | 将交付转为 running 并绑定同项目的 Run。 |
| `agentd remote delivery attempt HOST_ALIAS --delivery-id UUID --expected-version N --request-id UUID [--json]` | 使用版本检查递增交付尝试次数。 |
| `agentd remote decision list HOST_ALIAS --project-id UUID [--status pending\|answered\|expired\|cancelled] [--json]` | 列出项目范围内的人类决定，只输出 ID、状态和版本等安全元数据。 |
| `agentd remote decision create HOST_ALIAS --project-id UUID --question TEXT --option VALUE [--option VALUE ...] --request-id UUID [--default-option VALUE] [--json]` | 使用 caller request ID 幂等创建人类决定。决定问题和选项只发送到 Host，不会由 CLI 输出。 |
| `agentd remote decision answer HOST_ALIAS --decision-id UUID --answer VALUE --actor-id UUID --expected-version N --request-id UUID [--json]` | 使用 actor ID、caller request ID 和 expected version 回答决定。输出不包含问题、选项或回答文本。 |
| `agentd remote decision cancel HOST_ALIAS --decision-id UUID --actor-id UUID --expected-version N --request-id UUID [--json]` | 使用 actor ID、caller request ID 和 expected version 取消决定。 |
| `agentd remote decision expire HOST_ALIAS --decision-id UUID --actor-id UUID --expected-version N --request-id UUID [--json]` | 使用 actor ID、caller request ID 和 expected version 使决定过期。 |
| `agentd remote memory-proposal list HOST_ALIAS --project-id UUID [--bot-id UUID] [--task-id UUID] [--run-id UUID] [--json]` | 列出项目范围内的 Memory proposal，只输出 ID、归属 ID、状态、哈希、request ID 和版本等安全元数据。 |
| `agentd remote memory-proposal create HOST_ALIAS --project-id UUID --bot-id UUID --summary TEXT --content TEXT --request-id UUID [--task-id UUID] [--run-id UUID] [--json]` | 创建带 caller request ID 的 Memory proposal。内容和 source marker 只发送到 Host，不会由 CLI 输出。 |
| `agentd remote memory-proposal show HOST_ALIAS --proposal-id UUID [--project-id UUID] [--json]` | 查看单个 Memory proposal 的脱敏元数据，可用 project ID 断言范围。 |
| `agentd remote memory-proposal accept HOST_ALIAS --proposal-id UUID --expected-version N --request-id UUID [--project-id UUID] [--json]` | 使用 expected version 和 caller request ID 接受 proposal，Host 原子写入 Bot Memory。 |
| `agentd remote memory-proposal reject HOST_ALIAS --proposal-id UUID --expected-version N --request-id UUID [--project-id UUID] [--json]` | 使用 expected version 和 caller request ID 拒绝 proposal。 |
| `agentd remote memory-proposal supersede HOST_ALIAS --proposal-id UUID --expected-version N --request-id UUID [--project-id UUID] [--json]` | 使用 expected version 和 caller request ID 将 proposal 标记为 superseded。 |
| `agentd remote schedule-provision HOST_ALIAS --project-id UUID --coordinator-bot-id UUID [--base-branch BRANCH] [--no-worktree] [--config-dir DIR] [--data-dir DIR] [--json]` | 在远程 Host 调度任务，并按需自动创建和绑定托管 Worktree。 |
| `agentd remote bot-soul HOST_ALIAS --bot-id UUID [--set-file PATH --expected-version N] [--config-dir DIR] [--data-dir DIR] [--json]` | 读取远程 Bot Soul 和版本，或从常规文件安全更新 Soul。符号链接会被拒绝。 |
| `agentd remote bot-memory HOST_ALIAS --bot-id UUID [--append-fact TEXT --expected-version N]` / `[--search QUERY --limit N]` | 读取主 Memory，追加带版本检查的事实，或显示有界搜索命中。 |
| `agentd remote worktree-diff HOST_ALIAS --worktree-id UUID [--config-dir DIR] [--data-dir DIR] [--json]` | 显示 worktree 变更文件统计、截断状态和有界 patch。 |
| `agentd remote mcp-config HOST_ALIAS --run-id UUID [--config-dir DIR] [--data-dir DIR] [--json]` | 输出可直接传给外部 Agent CLI 的 MCP stdio command 和 args，不包含凭据。 |
| `agentd remote task-retry HOST_ALIAS --task-id UUID --expected-version N [--config-dir DIR] [--data-dir DIR] [--json]` | 对失败任务执行带版本检查的原子重试，并将状态重置为 `ready`。 |
| `agentd mcp --project-id UUID --role worker\|coordinator\|user [--bot-id UUID] [--scope SCOPE ...] [--data-dir DIR]` | 通过 stdio 提供 newline-delimited JSON-RPC MCP 项目工具。每次工具调用都会重新检查项目、角色、Bot 归属和 scope。 |
| `agentd mcp-config --project-id UUID --role worker\|coordinator\|user [--bot-id UUID] [--scope SCOPE ...] [--format json\|codex-toml\|claude-json]` | 离线生成不含 secret 或宿主机路径的 MCP stdio 配置片段。 |

示例：

```bash
agentd probe --json
agentd doctor --skip-version --json
agentd config validate .
agentd hosts add --name build-host --url https://build.example.test --credential-ref build_token
agentd secrets set build_token --from-stdin < ./build-token.txt
agentd pair create --client-name laptop --scope host:read --scope project:read
agentd pair exchange 'http://127.0.0.1:8732#ONE_TIME_TOKEN' --name build-host \
  --config-dir ~/.config/agentd --data-dir ~/.local/state/agentd
agentd remote probe build-host --skip-version
agentd remote connect build-host --json
agentd remote projects build-host
agentd remote schedule build-host \
  --project-id 00000000-0000-0000-0000-000000000001 \
  --coordinator-bot-id 00000000-0000-0000-0000-000000000002
agentd remote project-policy build-host \
  --project-id PROJECT_UUID --policy auto_after_tests --expected-version PROJECT_VERSION
agentd remote task-policy build-host \
  --task-id TASK_UUID --policy auto_after_review --expected-version TASK_VERSION
agentd remote task-policy build-host \
  --task-id TASK_UUID --clear --expected-version TASK_VERSION
agentd remote worktree-root build-host \
  --project-id PROJECT_UUID --path /var/lib/agentd/worktrees \
  --expected-version PROJECT_VERSION
agentd remote outbox build-host --status pending --limit 50
agentd remote delivery list build-host --project-id PROJECT_UUID --json
agentd remote delivery create build-host --project-id PROJECT_UUID \
  --message-id MESSAGE_UUID --request-id REQUEST_UUID
agentd remote delivery transition build-host --delivery-id DELIVERY_UUID \
  --status accepted --expected-version 1 --request-id REQUEST_UUID
agentd remote delivery bind-run build-host --delivery-id DELIVERY_UUID \
  --run-id RUN_UUID --expected-version 2 --request-id REQUEST_UUID
agentd remote delivery attempt build-host --delivery-id DELIVERY_UUID \
  --expected-version 3 --request-id REQUEST_UUID
agentd remote decision list build-host --project-id PROJECT_UUID --status pending
agentd remote decision create build-host --project-id PROJECT_UUID \
  --question "Select release channel" --option stable --option canary \
  --default-option stable --request-id REQUEST_UUID
agentd remote decision answer build-host --decision-id DECISION_UUID \
  --answer stable --actor-id CLIENT_UUID --expected-version 1 --request-id REQUEST_UUID
agentd remote decision cancel build-host --decision-id DECISION_UUID \
  --actor-id CLIENT_UUID --expected-version 1 --request-id REQUEST_UUID
agentd remote decision expire build-host --decision-id DECISION_UUID \
  --actor-id CLIENT_UUID --expected-version 1 --request-id REQUEST_UUID
agentd remote memory-proposal list build-host --project-id PROJECT_UUID --bot-id BOT_UUID
agentd remote memory-proposal create build-host --project-id PROJECT_UUID \
  --bot-id BOT_UUID --task-id TASK_UUID --run-id RUN_UUID \
  --summary "candidate fact" --content "private proposal body" \
  --request-id REQUEST_UUID
agentd remote memory-proposal show build-host --proposal-id PROPOSAL_UUID \
  --project-id PROJECT_UUID
agentd remote memory-proposal accept build-host --proposal-id PROPOSAL_UUID \
  --project-id PROJECT_UUID --expected-version 1 --request-id REQUEST_UUID
agentd remote memory-proposal reject build-host --proposal-id PROPOSAL_UUID \
  --expected-version 1 --request-id REQUEST_UUID
agentd remote memory-proposal supersede build-host --proposal-id PROPOSAL_UUID \
  --expected-version 1 --request-id REQUEST_UUID
agentd remote schedule-provision build-host \
  --project-id PROJECT_UUID --coordinator-bot-id COORDINATOR_BOT_UUID \
  --base-branch main
agentd remote bot-soul build-host --bot-id BOT_UUID
agentd remote bot-soul build-host --bot-id BOT_UUID \
  --set-file ./SOUL.md --expected-version 3 --json
agentd remote bot-memory build-host --bot-id BOT_UUID
agentd remote bot-memory build-host --bot-id BOT_UUID \
  --append-fact "released v0.2" --expected-version 4
agentd remote bot-memory build-host --bot-id BOT_UUID --search release --limit 10
agentd remote worktree-diff build-host --worktree-id WORKTREE_UUID
agentd remote mcp-config build-host --run-id RUN_UUID --json
agentd remote task-retry build-host --task-id TASK_UUID --expected-version 7
agentd mcp --project-id 00000000-0000-0000-0000-000000000000 \
  --role coordinator --scope project:read --scope task:write
```

### 外部 Agent CLI 的 MCP 接入片段

`mcp-config` 只在本机生成 `agentd` 命令和参数，不连接 Host，也不会读取或输出 refresh token。
生成的片段可直接粘贴到对应 Agent CLI 的配置文件中。Codex 使用 TOML，Claude Code 使用带
`mcpServers.agentd` 的 JSON。OpenCode 和 Agy 可以使用通用 JSON 中的 `command` 与 `args` 字段。

```bash
# Codex
agentd mcp-config --project-id PROJECT_UUID --role worker \
  --bot-id WORKER_BOT_UUID --scope project:read task:write --format codex-toml

# Claude Code
agentd mcp-config --project-id PROJECT_UUID --role worker \
  --bot-id WORKER_BOT_UUID --scope project:read task:write --format claude-json

# OpenCode
agentd mcp-config --project-id PROJECT_UUID --role worker \
  --bot-id WORKER_BOT_UUID --scope project:read task:write --format json

# Agy
agentd mcp-config --project-id PROJECT_UUID --role coordinator \
  --scope project:read task:write --format json
```

Windows `x86_64` 使用同样的参数和配置片段。命令字段固定为跨平台的 `agentd`，由当前系统的
`PATH` 解析二进制名称。

`hosts.toml` 只允许保存别名、`http`/`https` URL、可选 Host ID、Client ID、标签和 secret 引用，不能保存
Bearer token、refresh token 或其他敏感值。secret 值只保存在状态目录的 `secrets/` 文件中，
Unix 文件权限必须为用户私有。Windows 同样不会把 secret 放进 Host 配置、事件或日志。

### v0.2 跨平台运维速查

Linux `x86_64` 可以先用显式目录完成一次体检，再使用配对得到的别名进行远程运维：

```bash
state_dir="${XDG_STATE_HOME:-$HOME/.local/state}/agentd"
config_dir="${XDG_CONFIG_HOME:-$HOME/.config}/agentd"
agentd doctor --data-dir "$state_dir" --config-dir "$config_dir" --skip-version --json
agentd pair create --client-name linux-admin --scope host:read --scope project:read --scope task:write
# 在目标主机消费上一步生成的邀请
agentd pair exchange 'http://127.0.0.1:8732#ONE_TIME_TOKEN' --name build-host \
  --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote connect build-host --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote projects build-host --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote schedule build-host --project-id PROJECT_UUID \
  --coordinator-bot-id COORDINATOR_BOT_UUID --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote project-policy build-host --project-id PROJECT_UUID \
  --policy auto_after_tests --expected-version PROJECT_VERSION \
  --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote task-policy build-host --task-id TASK_UUID --clear \
  --expected-version TASK_VERSION --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote schedule-provision build-host --project-id PROJECT_UUID \
  --coordinator-bot-id COORDINATOR_BOT_UUID --base-branch main \
  --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote bot-soul build-host --bot-id BOT_UUID --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote bot-memory build-host --bot-id BOT_UUID --search release --limit 10 \
  --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote worktree-diff build-host --worktree-id WORKTREE_UUID \
  --config-dir "$config_dir" --data-dir "$state_dir"
agentd remote task-retry build-host --task-id TASK_UUID --expected-version TASK_VERSION \
  --config-dir "$config_dir" --data-dir "$state_dir"
```

Windows `x86_64` 使用 PowerShell 时，可以显式指定配置和状态目录：

```powershell
$stateDir = Join-Path $env:LOCALAPPDATA "agentd"
$configDir = Join-Path $env:APPDATA "agentd"
agentd.exe doctor --data-dir $stateDir --config-dir $configDir --skip-version --json
agentd.exe pair create --client-name windows-admin --scope host:read --scope project:read --scope task:write
# 在目标主机消费上一步生成的邀请
agentd.exe pair exchange "http://127.0.0.1:8732#ONE_TIME_TOKEN" --name build-host `
  --config-dir $configDir --data-dir $stateDir
agentd.exe remote connect build-host --config-dir $configDir --data-dir $stateDir
agentd.exe remote projects build-host --config-dir $configDir --data-dir $stateDir
agentd.exe remote schedule build-host --project-id PROJECT_UUID `
  --coordinator-bot-id COORDINATOR_BOT_UUID --config-dir $configDir --data-dir $stateDir
agentd.exe remote project-policy build-host --project-id PROJECT_UUID `
  --policy auto_after_tests --expected-version PROJECT_VERSION `
  --config-dir $configDir --data-dir $stateDir
agentd.exe remote task-policy build-host --task-id TASK_UUID --clear `
  --expected-version TASK_VERSION --config-dir $configDir --data-dir $stateDir
agentd.exe remote schedule-provision build-host --project-id PROJECT_UUID `
  --coordinator-bot-id COORDINATOR_BOT_UUID --base-branch main `
  --config-dir $configDir --data-dir $stateDir
agentd.exe remote bot-soul build-host --bot-id BOT_UUID --config-dir $configDir --data-dir $stateDir
agentd.exe remote bot-memory build-host --bot-id BOT_UUID --search release --limit 10 `
  --config-dir $configDir --data-dir $stateDir
agentd.exe remote worktree-diff build-host --worktree-id WORKTREE_UUID `
  --config-dir $configDir --data-dir $stateDir
agentd.exe remote task-retry build-host --task-id TASK_UUID --expected-version TASK_VERSION `
  --config-dir $configDir --data-dir $stateDir
agentd.exe mcp-config --project-id PROJECT_UUID --role worker `
  --bot-id WORKER_BOT_UUID --scope project:read task:write --format claude-json
```

`doctor --json` 适合 CI 或开机检查。`fail` 会返回非零退出码，只有 `ok` 和 `warn` 时返回 0。
`remote connect` 的 `--after` 参数可以带上客户端最后观察到的事件序号，输出会报告
`event_replay` 是 `available` 还是需要重新获取 snapshot。远程运维命令都不会打印 refresh token。
`bot-soul --set-file` 只接受普通文件并拒绝符号链接。Soul 和 Memory 写入、任务重试都会携带
`expected_version`，遇到并发修改时请重新读取版本后重试。MCP 配置只输出 command 和 args，
worktree diff 的 patch 默认最多 256 KiB，Memory 搜索最多返回 50 条命中。

## Bot Soul 和 Memory

项目可以把 Bot 的可移植上下文放在 `.agentd/bots/<role>/`，例如：

```text
.agentd/
  project.toml
  bots/
    coordinator/
      SOUL.md
      MEMORY.md
      memory/
        release.md
        incidents/2026-12.md
```

- `SOUL.md` 描述稳定的角色、行为边界和沟通风格。兼容旧项目仍可使用 `role.md`。
- `MEMORY.md` 保存主记忆。兼容旧项目仍可使用 `memory.md`。`agentd config validate` 会检查文件存在、可读且位于项目根内。
- `memory/<topic>.md` 是按主题组织记忆的可移植命名约定。运行时的 Memory Notes 以一到两个安全主题段作为 topic 保存，并通过 API 或 MCP 读取和更新。主题会做规范化，拒绝 `..`、绝对路径和反斜杠。
- `start-agent` 会把 Bot 的 `system_prompt`、`SOUL.md` 和 `MEMORY.md` 组合为系统上下文后注入 PTY。主 Memory 最多注入 16 KiB，超出部分会标记截断。主题 Notes 需要通过记忆工具按需读取，不会绕过项目权限自动注入。
- MCP 记忆工具包括 `bot.soul.read`、`bot.soul.update`、`bot.memory.read`、`bot.memory.append_fact`、`bot.memory.search`、`bot.memory.note.list`、`bot.memory.note.read` 和 `bot.memory.note.write`。读取至少需要 `project:read`，写入根据工具需要 `project:write` 或 `task:write`，并且写入使用 `expected_version` 做乐观并发检查。

主 Memory 的事实追加会按 Host 当前日期前置到 `MEMORY.md`。不要把凭据、配对 token 或其他敏感
信息写入 Soul、Memory、主题 Notes、任务消息、事件或 Artifact。

## 当前 API

打开 `http://127.0.0.1:8732/` 可以使用内置 Web UI。UI 首次访问本机服务时会尝试通过
一次性配对自动获取浏览器会话令牌。连接其他 Host 时，可以粘贴带 `#token` 的配对邀请，
或填写远程地址和 Bearer Token。令牌只保存在当前浏览器的 localStorage。

远程 UI 访问需要在目标 Host 显式配置允许的来源。例如 B 电脑上的 UI 访问 A 电脑时，A
电脑启动服务前设置 `AGENTD_CORS_ORIGINS=http://127.0.0.1:8732,http://100.64.0.20:8732`。
默认不开放跨来源 CORS，避免其他网页读取本机配对邀请。

远程 Host 列表支持重新连接和从当前浏览器移除。移除只清除浏览器保存的 Host 记录和 token，
不会撤销远程 Host 上的客户端凭据。需要撤销凭据时使用 Host 管理员的 client revoke 接口。
同一个远程 Host 可以用不同配对邀请加入多个权限配置。文件浏览器会沿用当前 Host 的 scope，
只有 `file:write` 配置可以新建、保存、删除、复制和移动文件，切换 Host 后需要重新选择项目。

除了 health、hello 和配对创建接口，资源 CRUD、Run 控制、事件列表和 WebSocket 都要求
`Authorization: Bearer <refresh_token>`。写入接口还会检查对应 scope。

`GET /api/v1/agents/probe?check_version=true` 返回当前 Host 上 Codex、Claude Code、OpenCode、
Agy 和 Custom 五类适配器的能力声明与探测结果，需要 `host:read` scope。设置
`check_version=false` 时只检查可执行文件和能力，不运行 provider 的版本命令。远程客户端对应
提供 `RemoteClient::probe_agents`。

```text
GET  /api/v1/health
GET  /api/v1/hello
POST /api/v1/pair/create
POST /api/v1/pair/exchange
POST /api/v1/clients/{client_id}/revoke
POST /api/v1/connect
POST /api/v1/ws-tickets
GET  /api/v1/snapshot?after=0
POST /api/v1/commands
GET  /api/v1/projects
POST /api/v1/projects
GET  /api/v1/projects/{project_id}/bots
POST /api/v1/projects/{project_id}/bots
GET  /api/v1/bots/{bot_id}/soul
PUT  /api/v1/bots/{bot_id}/soul
GET  /api/v1/bots/{bot_id}/memory
PUT  /api/v1/bots/{bot_id}/memory
POST /api/v1/bots/{bot_id}/memory/facts
GET  /api/v1/bots/{bot_id}/memory/notes?q=query&limit=50
GET  /api/v1/bots/{bot_id}/memory/notes/{topic}
PUT  /api/v1/bots/{bot_id}/memory/notes/{topic}
DELETE /api/v1/bots/{bot_id}/memory/notes/{topic}
GET  /api/v1/projects/{project_id}/tasks
POST /api/v1/projects/{project_id}/tasks
GET  /api/v1/projects/{project_id}/runs
POST /api/v1/projects/{project_id}/runs
GET  /api/v1/projects/{project_id}/worktrees
POST /api/v1/projects/{project_id}/worktrees
POST /api/v1/projects/{project_id}/push
POST /api/v1/worktrees/{worktree_id}/remove
POST /api/v1/worktrees/{worktree_id}/cleanup
GET  /api/v1/worktrees/{worktree_id}/status
GET  /api/v1/worktrees/{worktree_id}/diff?max_bytes=262144
POST /api/v1/tasks/{task_id}/transition
POST /api/v1/tasks/{task_id}/delivery
POST /api/v1/tasks/{task_id}/delivery/evaluate
POST /api/v1/tasks/{task_id}/merge
GET  /api/v1/projects/{project_id}/tools?role=authorized_user&bot_id=uuid
POST /api/v1/projects/{project_id}/tools/call
PATCH /api/v1/tasks/{task_id}/assignee
GET  /api/v1/tasks/{task_id}/dependencies
POST /api/v1/tasks/{task_id}/dependencies
POST /api/v1/runs/{run_id}/start
POST /api/v1/runs/{run_id}/start-agent
POST /api/v1/runs/{run_id}/restart
GET  /api/v1/runs/{run_id}/messages
POST /api/v1/runs/{run_id}/messages
POST /api/v1/runs/{run_id}/read
POST /api/v1/runs/{run_id}/stop
POST /api/v1/runs/{run_id}/input
POST /api/v1/runs/{run_id}/resize
GET  /api/v1/runs/{run_id}/output
GET  /api/v1/runs/{run_id}/terminal
GET  /api/v1/events?after=0  # 需要 Bearer token
GET  /api/v1/projects/{project_id}/files?path=relative-dir
GET  /api/v1/projects/{project_id}/files/{relative_path}
PUT  /api/v1/projects/{project_id}/files/{relative_path}
DELETE /api/v1/projects/{project_id}/files/{relative_path}
POST /api/v1/projects/{project_id}/directories
POST /api/v1/projects/{project_id}/files/batch-delete
POST /api/v1/projects/{project_id}/files/batch-copy
POST /api/v1/projects/{project_id}/files/batch-move
GET  /api/v1/projects/{project_id}/messages?task_id=uuid
POST /api/v1/projects/{project_id}/messages
GET  /api/v1/projects/{project_id}/artifacts?task_id=uuid&cursor=opaque&limit=50
POST /api/v1/projects/{project_id}/artifacts?task_id=uuid&kind=log
POST /api/v1/projects/{project_id}/artifact-uploads
GET  /api/v1/artifact-uploads/{upload_id}
PATCH /api/v1/artifact-uploads/{upload_id}
POST /api/v1/artifact-uploads/{upload_id}/complete
DELETE /api/v1/artifact-uploads/{upload_id}
GET  /api/v1/artifacts/{artifact_id}
DELETE /api/v1/artifacts/{artifact_id}
POST /api/v1/artifacts/{artifact_id}/import
WS   /api/v1/events/ws?after=0  # 需要 Bearer token
```

`hello` 和 `connect` 的能力列表包含 `merge_policy`、`project_tools` 与 `bot_memory`。交付策略评估使用
认证客户端实际获得的 scope。项目工具调用会在 Host 侧再次校验角色、Bot 和项目归属，以及
每个工具声明的 scope。

Web UI 的项目文件浏览器使用 `file:read` 和 `file:write` scope。它可以浏览项目根目录下的
安全路径，读取、创建、保存和删除 UTF-8 文件，创建目录，并使用读取时的 SHA-256 做乐观并发检查。
文件列表支持多选、批量删除、批量复制和批量移动。批量请求会先校验所有条目，最多接受 100 个文件，
默认拒绝覆盖已有目标，并为每个传输或删除写入独立的审计事件。

事件分页响应包含 `events`、`snapshot_required`、`oldest_event_seq` 和 `last_event_seq`。
认证后的 snapshot 还包含按 Run ID 索引的 `unread_counts`，用于 Run 列表显示未读数量。
当请求的游标早于保留窗口时，客户端应先获取 snapshot，再从最新序列继续连接。远程客户端库
提供 `RemoteClient::events_page` 读取这组重连元数据。

浏览器 Web UI 通过 `POST /api/v1/ws-tickets` 获取 60 秒有效的一次性事件或终端票据，再建立
WebSocket。票据绑定请求 scope 和终端 Run ID，长期 refresh token 不会放入 WebSocket URL。
事件流断线后会使用最新事件序列重新申请票据并指数退避重连。Agent 对话区会把用户输入和
Agent 输出显示为聊天消息，底层终端日志默认折叠。对话会保留已显示的输出，使用最后收到的
chunk 序列回放并恢复连接。展开终端控制与日志后可以查看原始输出和调整 PTY 行列。

Run 对话消息通过独立的持久化接口保存。`GET /api/v1/runs/{run_id}/messages` 支持 `before` 游标、
`limit` 和 `q` 搜索参数，返回 `next_cursor` 与 `unread_count`。`POST` 只接受用户消息，
`POST /api/v1/runs/{run_id}/read` 更新当前配对客户端的已读游标。Agent 输出由 Host 按 PTY 输出
chunk 序列写入，重复序列会幂等去重，因此客户端重连和重新加载历史不会产生重复聊天消息。

Artifact 接口使用 `file:read` 和 `file:write` scope。上传内容可以是二进制，单个 Artifact
限制为 32 MiB。服务把内容放在 `$XDG_STATE_HOME/agentd/artifacts/<project-id>/`，数据库只保存
相对于该 artifact 根的路径。导入请求只能写入项目根内的相对路径，服务会拒绝绝对路径、`..`
穿越和所有符号链接，并使用同目录临时文件、fsync 和原子替换。

Artifact 列表返回 `artifacts` 和 `next_cursor`。拿到 `next_cursor` 后，把它原样作为下一次请求的
`cursor` 参数即可继续翻页。cursor 是 URL-safe 的不带填充 Base64 字符串。单页最多返回 100 条，
默认 50 条。AgentD 借鉴 Orca 的显式 Artifact 生命周期和游标列表，但 Artifact 仍属于 Host 和项目，
不生成公共云分享链接。

大文件使用可恢复上传。客户端先创建上传会话并声明总大小，然后使用
`Content-Range: bytes <start>-<end>/<total>` 发送连续分片。服务端只接受从当前
`received_bytes` 开始的分片，连接中断后客户端读取会话状态并从该偏移继续。完成请求会重新
流式计算 SHA-256，校验声明的 hash 后才生成 Artifact。未完成会话可以显式取消。

终端 WebSocket 支持 `?after=<sequence>`，服务会先回放保留窗口中序列大于该值的 PTY 输出，
再发送实时事件。客户端可以把断线前收到的最后序列带回重连，避免重复渲染已有输出。

远程请求先在 A 主机的 loopback 接口创建配对邀请，再在 B 电脑使用邀请交换 refresh token。
配对链接默认基地址是 `http://127.0.0.1:8732`，通过 Tailscale Serve 使用 HTTPS 时设置
`AGENTD_PUBLIC_URL` 为外部地址。后续远程 HTTP 和 WebSocket 请求都带
`Authorization: Bearer <refresh_token>`。

示例，以下请求假设已经完成配对并设置了 refresh token。

```bash
export AGENTD_TOKEN='<refresh-token>'
curl -X POST http://127.0.0.1:8732/api/v1/projects \
  -H "authorization: Bearer $AGENTD_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"name":"demo","root_path":"/home/me/src/demo"}'
```

已创建 Run 后，可以让 adapter 选择 Bot 对应的 CLI 并使用 PTY 启动。

```bash
curl -X POST http://127.0.0.1:8732/api/v1/runs/<run-id>/start-agent \
  -H "authorization: Bearer $AGENTD_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"task_prompt":"先运行测试，然后修复失败项"}'
```

Custom Bot 需要在请求中提供 `command_override`。

Bot Soul 和 Memory API 使用 `project:read` 读取，使用 `project:write` 写入。Soul 和主 Memory
更新请求包含 `protocol`、`expected_version` 和 Markdown 内容。Fact 请求包含
`protocol`、`expected_version` 和单行 `fact`，服务按当前日期前置到 `MEMORY.md`。Notes 以一到两个
安全主题段命名，写入和删除按 Note 自身版本检查。Notes 列表不带 `q` 时返回笔记，带 `q` 时返回
有界搜索命中，`limit` 最大为 50。

`start-agent` 启动时会调用 Bot prompt context 组合逻辑，把 `system_prompt`、`SOUL.md` 和
`MEMORY.md` 作为系统提示注入。主 Memory 最多注入 16 KiB，超出部分会带截断标记。三者都为空时
仍发送 `None`，保持没有 Bot 上下文时的兼容行为。

任务交付状态通过 `POST /api/v1/tasks/{task_id}/delivery` 更新，请求包含
`expected_version` 和 `status`。交付状态按 `none -> proposed -> approved -> merging -> merged`
推进，合并失败进入 `merge_failed` 后可以重试合并或拒绝。只有处于 `review` 或 `completed` 的任务
才能提出交付结果，所有更新都会写入版本号和领域事件。

`POST /api/v1/tasks/{task_id}/merge` 执行真实的 Git merge。请求包含任务版本号和关联的
`worktree_id`。服务检查 Worktree 没有活动 Run、源分支与记录一致、项目 checkout 和源
Worktree 都是干净状态，然后使用 `git merge --no-ff --no-edit` 合并到项目当前分支。冲突时
服务执行 `git merge --abort`，任务进入 `merge_failed`，项目 checkout 保持可继续使用。
`main`、`master` 和 `trunk` 默认受保护。目标分支属于这组名称时，merge 请求还必须设置
`allow_protected_branch=true`，否则服务返回冲突且不会执行 Git 操作。

合并后的 Worktree 可以通过 `POST /api/v1/worktrees/{worktree_id}/cleanup` 清理。清理默认拒绝
未提交修改和活动 Run，只有显式 `force=true` 才会跳过 dirty 检查。远程分支推送通过
`POST /api/v1/projects/{project_id}/push` 显式触发，请求包含 remote 名称和可选 branch。推送前
服务检查项目 checkout 干净，推送失败不会改变任务交付状态。推送到受保护分支时同样需要
`allow_protected_branch=true`，请求还可以通过 `retries` 设置有限次数的失败重试。

任务依赖使用 `task_dependencies` 表保存。只有依赖任务处于 `completed` 或 `archived` 时，任务
才能进入 `ready` 并被调度。`project.schedule` 是幂等 command，payload 需要提供
`project_id` 和 `coordinator_bot_id`。`task.assign` 使用任务版本号为任务设置或清除 Worker Bot。
Coordinator Bot 会为已分配 Worker Bot 的 ready 任务原子地
创建 queued Run，并把任务推进到 `dispatching`。调度结果会分别返回 `dispatched` 和 `blocked`，
真正启动 Agent 仍通过对应 Run 的 `start-agent` 接口完成。

架构约束和后续协议设计见 [`docs/design-v0.1.md`](docs/design-v0.1.md)。

Host 启动时会在 HTTP 监听前恢复上一次进程退出时遗留的未结算 Run。`starting`、`running` 和
`waiting_user` 进入 `failed`，`cancel_requested` 进入 `cancelled`。关联仍在活动状态的
Worktree 会恢复为 `retained`。恢复在 SQLite 事务中执行并且可以重复执行，不会把 Run 默认为
`completed`。

## 浏览器 E2E

仓库提供一套使用真实无头 Chrome 的聊天 UI 端到端测试。测试通过 Chrome DevTools
Protocol 驱动浏览器，不需要 npm、Playwright 或外部浏览器服务。它会启动临时 `agentd`
实例，创建项目、Bot、任务和 Run，写入 PTY 输出，然后验证 Run 未读数、聊天历史分页、
实时事件消息、搜索、标记已读、终端连接与日志、项目创建、文件浏览、文件和目录创建、批量删除、
批量复制、批量移动、保存、删除和并发冲突、Artifact 上传/导入/删除以及事件筛选。测试还会启动
第二个 Host，验证配对邀请、只读和读写权限切换、断线恢复、重连操作、凭据撤销和移除 Host。

本地安装 Chrome 后运行：

```bash
python3 tests/e2e_chat.py
```

默认使用 `/opt/google/chrome/chrome`。如果 Chrome 安装在其他位置，可以设置
`AGENTD_E2E_CHROME`。设置 `AGENTD_E2E_SCREENSHOT=/tmp/agentd-e2e.png` 可以在成功后保存
当前页面截图。该测试是显式 opt-in，不会包含在默认 `cargo test --workspace` 中。

### Run journal diagnostics

`agentd run-journal --bot <bot-id> --limit 20 --json` reads local `journal/*` bot notes and emits a bounded, redacted summary. Optional `--project`, `--task`, and `--run` filters are applied only to matching allowlisted journal identifiers. Without `--bot`, the command returns a successful JSON diagnostic with `available: false`; remote journal enumeration is currently unavailable. The output never includes prompts, memory bodies, tokens, absolute paths, or raw provider stderr.
