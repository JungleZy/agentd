# AgentD design v0.1

本文定义第一版 AgentD 的产品边界、文件管理方式、远程协议和任务状态机。
它描述的是需要长期保持稳定的行为。具体 crate、数据库库和前端组件可以调整，
但调整不能改变本文确定的边界而不更新版本。

## 1. 目标

AgentD 是一个单文件 Rust 服务，用于管理多个编码 Agent。每个安装都可以同时
托管本机项目、连接远程主机，并向其他设备提供远程控制。

核心工作流如下。

```text
用户
  ↓
项目协调 Bot
  ↓
任务图和角色分派
  ↓
Worker Bot 在独立 worktree 中执行
  ↓
测试、审查和产物汇总
  ↓
按照项目策略合并或等待用户决定
```

第一版支持这些 Agent CLI。

- Codex
- Claude Code
- OpenCode
- Agy
- 用户配置的自定义 CLI

第一版支持 Linux `x86_64`、Windows `x86_64` 主机和 Tailscale 远程连接。服务本身使用 HTTP 和 WebSocket，
远程网络默认由 Tailscale Serve、Tailscale 网络地址或同等安全隧道提供。

## 2. 非目标

第一版暂不包含以下系统。

- 公共云端中继
- 手机客户端
- 插件市场
- 浏览器自动化和 Computer Use
- Slack、Linear、Jira 等外部连接器
- 多租户 SaaS 账号体系
- 面向所有厂商的专用私有协议

这些功能可以在协议稳定后增加。它们不应成为第一版核心运行时的依赖。

## 3. 术语和边界

### 3.1 Host

Host 是一个拥有文件系统、进程、Git 仓库、凭据和 Agent session 的执行环境。
每个 `agentd` 实例都拥有一个 Host ID。Host ID 在服务重启和网络地址变化后保持不变。

Host 是文件和进程的最终所有者。客户端只能通过 Host API 操作它们。

### 3.2 Project

Project 是一个项目上下文和 Bot 群。它绑定一个主目录或 Git 仓库，包含 Bot、任务、
消息、worktree、产物和运行策略。Project 持久化 `merge_policy`，默认值为 `manual`。

Project 的组织边界不等于安全沙箱。文件权限仍由 Host 的操作系统用户决定，API 只允许
访问项目配置的工作区范围。

### 3.3 Bot Definition

Bot Definition 是一个长期存在的角色配置。它包括角色说明、系统提示词、Agent adapter、
模型参数、工具权限和项目上下文。

Bot Definition 还可以保存版本化的 `SOUL.md` 和 `MEMORY.md` 内容。项目配置目录中的
`.agentd/bots/<role>/SOUL.md`、`.agentd/bots/<role>/MEMORY.md` 是可提交的来源文件，兼容旧项目的
`role.md` 和 `memory.md`。Soul 描述稳定的行为和风格，Memory 保存历史上下文。按主题组织时，
`memory/<topic>.md` 是可移植的命名约定，运行时以 Memory Note 的 topic 作为逻辑路径，不允许
绝对路径、`..` 或反斜杠。Memory Notes 支持列表、读取、更新、删除和有界文本搜索，所有写入
使用乐观并发版本号。主题 Notes 通过 API 或 MCP 按需读取，`start-agent` 只自动注入 system prompt、
Soul 和主 Memory。

### 3.4 Bot Run

Bot Run 是 Bot 执行一个任务的一次会话。Run 绑定一个 Host、Project、Task、Bot、provider
instance、worktree 和可选的本地进程 ID。Bot Definition 可以拥有多个历史 Run，但一个
普通任务默认只有一个 active Run。

### 3.5 Coordinator Bot

每个 Project 有一个协调 Bot。协调 Bot 通过项目控制工具读取任务图、创建任务、分派 Worker、
读取产物、要求返工和生成汇总。

协调 Bot 默认不直接修改项目代码，也不占用普通开发 worktree。需要修改代码时，它可以显式
创建一个规划或整合 worktree。

### 3.6 Task

Task 是项目中的工作项。Task 具备依赖关系、角色分派、执行策略、结果和交付状态，并可选地
持久化 `merge_policy_override` 覆盖 Project 默认合并策略。

### 3.7 Artifact

Artifact 是任务产生的报告、补丁、测试结果、截图、日志索引或其他文件。Artifact 默认存放
在 Host 状态目录，用户可以显式导出到项目目录。

## 4. 部署模型

### 4.1 单文件服务

交付物是一个 Rust 可执行文件。

```text
agentd
```

它同时提供以下能力。

- 本地 Host 服务
- Web UI 静态资源
- HTTP API
- WebSocket 事件流
- Agent 进程和 PTY 管理
- Git worktree 管理
- 远程 Host 连接
- CLI 入口

这里的单文件指单个可执行文件。数据库、日志、密钥、项目文件和 worktree 仍然需要
文件系统，因此不会把所有运行数据塞入二进制。

### 4.2 Host 和客户端的双重角色

一个 `agentd` 实例可以同时托管本地项目并连接其他 Host。

```text
┌────────────────────── B 电脑 ──────────────────────┐
│ agentd B                                             │
│  ├── B 的本地 Host                                   │
│  ├── B 的 Web UI                                     │
│  └── Remote Connector ───────┐                       │
└──────────────────────────────┼───────────────────────┘
                               │ Tailscale + HTTPS
┌──────────────────────────────┼───────────────────────┐
│ agentd A                     ▼                       │
│  ├── A 的 Host API                                    │
│  ├── A 的项目和数据库                                 │
│  ├── A 的 Agent 进程                                  │
│  └── A 的 worktree                                    │
└──────────────────────────────────────────────────────┘
```

B 的 UI 展示 A 上的项目时，文件、进程、凭据和 Agent session 仍归 A 所有。B 不会把自己的
文件系统或环境变量注入 A 的运行环境。

第一版 Web UI 由 `agentd` 二进制直接提供。它包含 Host 切换、项目选择、Bot 创建、任务创建
和状态推进、事件列表以及远程 Host 配置。UI 通过 `/api/v1/snapshot` 重建项目视图，写入操作
继续使用同一套带 scope 的 HTTP API。

### 4.3 网络入口

默认绑定地址是 `127.0.0.1`。用户可以通过 Tailscale Serve 暴露本地服务，也可以配置一个
受控的反向代理。

跨来源浏览器请求默认关闭。需要让 B 电脑上的 Web UI 直接访问 A 电脑时，在 A 上设置
`AGENTD_CORS_ORIGINS`，值为逗号分隔的完整 UI 来源。服务只允许这些来源，配对邀请不会因为
任意网页请求而暴露。

第一版不支持 Tailscale Funnel 作为默认部署方式。服务不应因为用户执行了错误的网络命令
而自动变成公网服务。

## 5. 文件和数据管理

文件管理分成项目文件、运行时状态、worktree、产物和临时附件五类。

### 5.1 Host 状态目录

Linux 默认使用 XDG 目录。

```text
$XDG_CONFIG_HOME/agentd/
  config.toml
  hosts.toml

$XDG_STATE_HOME/agentd/
  host-id
  agentd.sqlite3
  secrets/
  logs/
  sessions/
  artifacts/
  staging/
  worktrees/
```

如果变量未设置，默认分别使用 `~/.config/agentd` 和 `~/.local/state/agentd`。

Windows 配置目录优先为 `%APPDATA%\\agentd`，状态目录优先为 `%LOCALAPPDATA%\\agentd`。Artifact
目录优先为 `%LOCALAPPDATA%\\agentd\\artifacts`，如果 `%LOCALAPPDATA%` 不可用则回退到
`%USERPROFILE%\\.agentd\\artifacts`。

配置目录保存非敏感用户偏好。状态目录保存数据库、运行记录、会话恢复数据和文件内容。
凭据使用操作系统密钥环时只在数据库保存引用。没有可用密钥环时使用权限为用户私有的
加密文件，并在启动时拒绝过宽的权限。

`hosts.toml` 位于配置目录，由 `agentd hosts` 管理。每个 `[[hosts]]` 项至少包含 `name` 和
`url`，可以包含 `host_id`、`default_labels` 和 `credential_ref`。URL 只能使用 `http` 或
`https`，`credential_ref` 只引用状态目录中的 secret 名称。文件中不得出现 Bearer token、
refresh token、密码、API key 或其他敏感值，服务拒绝符号链接并使用临时文件和原子替换更新。
`agentd hosts list` 只输出元数据，`add` 和 `remove` 会校验别名、URL、标签和引用。

状态目录的 `secrets/` 保存按名称索引的私有 secret 文件。`agentd secrets list` 只返回名称，
`set --from-stdin` 从标准输入写入值，`delete` 删除值。Unix 文件权限必须是用户私有，服务
不得把 secret 值写入任务消息、事件、日志、Artifact 或协议错误。Windows 使用相同的逻辑布局，
由 `%LOCALAPPDATA%\\agentd` 或显式 `--data-dir` 选择状态根目录。

### 5.2 项目目录

用户选择的项目主目录保持原样。AgentD 不把运行时数据库写入项目根目录。

项目可以选择提交以下可移植配置。

```text
project-root/
  .agentd/
    project.toml
    bots/
      product/
        SOUL.md
        MEMORY.md
        memory/
          roadmap.md
      developer/
        SOUL.md
    policies.toml
```

`.agentd/project.toml`、角色提示词、Soul、Memory、主题 Notes 和策略文件不能包含凭据、配对 token
或 session 日志。`role.md` 和 `memory.md` 仍然是兼容旧项目的文件名。`config validate` 只读取
项目根内的 regular file，拒绝符号链接、路径穿越和敏感配置键。主题 Notes 的运行时存储由 Host
负责，项目文件与数据库之间的导入或同步必须是显式操作。
这些文件由用户选择是否纳入 Git。数据库和运行时目录永远不放在这里。

### 5.3 Worktree 目录

每个代码 Task 默认拥有一个 worktree。默认位置是项目主目录的同级目录，避免污染主 checkout。

```text
parent/
  project/
  .agentd-worktrees/
    <project-id>/
      <task-id>-<slug>/
```

用户可以在 Project 设置中指定 Host 上的 worktree 根目录。目录必须位于允许的 Host 路径中。
服务通过 `PATCH /api/v1/projects/{project_id}/worktree-root` 更新此配置，请求携带
`expected_version` 和可选的绝对 `worktree_root`。配置路径不能包含控制字符，路径本身及其父目录
不能穿过符号链接。设置 `AGENTD_ALLOWED_WORKTREE_ROOTS` 后，路径必须位于
`std::env::split_paths` 解析出的某个允许根目录内。没有设置该变量时仍拒绝 `/` 或 Windows 盘符根，
并允许其他可检查的绝对目录。更新事件只记录项目 ID、是否配置和新版本，不记录宿主机路径。
Worktree 的创建、移动、清理和删除只能由 Worktree Service 执行。

未配置根目录时，创建路径限定在项目同级 `.agentd-worktrees/<project-id>/` 下。
配置根目录后，API 中的相对路径以该目录为基准。两种情况都通过 Host 的允许路径检查。

建议的分支命名为：

```text
agentd/<project-slug>/<task-id>-<slug>
```

分支名只是 Git 标识。任务和 Worktree 的关联以数据库 ID 为准，不能通过分支名推断权限。

Coordinator 调度可以在创建 queued Run 后自动 provision Worktree。自动 provision 使用上述
受管目录、`agentd/<project-slug>/<short-task-id>-<slug>` 分支名和可选的 base branch。Git
仓库无效、路径校验失败或 Git 操作失败时，已写入的 Task/Run 状态保持不变，响应在对应的
dispatch 项中返回不含宿主机绝对路径的 `worktree_error`。已存在活动 Worktree 的任务不会
重复创建 Worktree。

### 5.4 Artifact 和附件

Artifact 默认写入：

```text
$XDG_STATE_HOME/agentd/artifacts/<project-id>/<opaque-file>
```

每个 Artifact 记录内容 hash、MIME 类型、大小、创建者、Host、Task 和保留策略。

用户上传的附件先进入 `staging`。Agent 只能收到经过任务权限检查的附件引用。把附件导入
项目工作区必须经过显式 `artifact_import` 操作，并产生审计事件。

当前 API 的 v0.1 实现使用 `$XDG_STATE_HOME/agentd/artifacts/<project-id>/` 保存上传内容，
数据库中的 `Artifact.path` 是相对于 artifact 根的路径。`task_id` 仍然保存在数据库中，目录暂时
不再重复 task ID。上传、下载和导入都需要 Bearer token，分别检查 `file:write`、
`file:read` 和 `file:write`。

接口如下。

```text
GET  /api/v1/projects/{project_id}/artifacts?task_id=uuid&cursor=opaque&limit=50
POST /api/v1/projects/{project_id}/artifacts?task_id=uuid&kind=log
GET  /api/v1/artifacts/{artifact_id}
DELETE /api/v1/artifacts/{artifact_id}
POST /api/v1/artifacts/{artifact_id}/import
POST /api/v1/projects/{project_id}/artifact-uploads
GET  /api/v1/artifact-uploads/{upload_id}
PATCH /api/v1/artifact-uploads/{upload_id}
POST /api/v1/artifact-uploads/{upload_id}/complete
DELETE /api/v1/artifact-uploads/{upload_id}
```

上传内容可以是二进制，单个 Artifact 限制为 32 MiB。Artifact 事件只包含项目、任务、类型、
MIME、大小和 hash，不包含宿主机绝对路径或内容。导入事件包含项目内相对路径，并同时产生
`file.changed` 事件。

删除 Artifact 会移除 Host 状态目录中的暂存文件并产生 `artifact.deleted` 事件。已经导入项目
工作区的副本不受删除 Artifact 影响。

Artifact 列表返回 `{ artifacts, next_cursor }`。客户端把响应中的 `next_cursor` 原样放入下一次
请求的 `cursor` 参数。游标是 URL-safe 的不带填充 Base64 字符串，按创建时间和 Artifact ID 排序，
只对产生它的项目和任务过滤条件有效。服务端仍接受 v0.1 早期返回的明文游标。
服务端会限制单页最多 100 条，省略 `limit` 时默认返回 50 条。这个显式生命周期和游标列表借鉴
了 Orca 的 artifact 使用方式，但 AgentD 保留 Host、项目和权限范围，不提供公共云分享链接。

可恢复上传会话保存在 SQLite 的 `artifact_uploads` 表中，临时内容位于 Host 状态目录的
`artifacts/staging/`。创建请求声明 `size_bytes`，分片请求必须带
`Content-Range: bytes <start>-<end>/<total>`。服务端只接受 `start == received_bytes` 的
连续分片。状态接口返回当前偏移，客户端可以在连接中断后继续上传。完成请求会流式读取暂存
文件并重新计算 SHA-256，hash 不匹配时不会生成 Artifact。会话完成或取消后，暂存记录被删除，
分别产生 `artifact.upload.completed` 或 `artifact.upload.aborted` 事件。

### 5.5 文件 API 规则

文件 API 使用 Host-qualified workspace ID，不接受一个没有 Host 归属的裸路径。

```text
file.read(host_id, workspace_id, relative_path)
file.write(host_id, workspace_id, relative_path, content, expected_hash)
file.delete(host_id, workspace_id, relative_path, expected_hash)
file.mkdir(host_id, workspace_id, relative_dir)
file.batch_delete(host_id, workspace_id, files[{relative_path, expected_hash}])
file.batch_copy(host_id, workspace_id, files[{source, destination, expected_hash}])
file.batch_move(host_id, workspace_id, files[{source, destination, expected_hash}])
file.list(host_id, workspace_id, relative_dir, cursor)
```

实现必须满足以下条件。

- 先解析 Host 和 workspace，再解析相对路径
- 拒绝 `..` 穿越和未授权绝对路径
- 明确规定符号链接是否可以离开 workspace root
- 写入支持 `expected_hash`，内容发生变化时返回冲突
- 删除支持 `expected_hash`，内容发生变化时返回冲突
- 目录创建只接受项目根内的相对路径，并在目标已存在时返回冲突
- 协议中的相对路径统一使用 `/` 作为逻辑分隔符，主机本地文件系统可以使用自己的分隔符
- 批量删除在执行前校验全部路径、文件类型和 `expected_hash`，单次最多 100 个文件
- 批量复制和移动只接受文件，目标必须不存在，单次最多 100 个文件，源路径和目标路径不得交叉
- 文件写入使用临时文件、fsync 和原子替换
- 读取大文件时使用分页或流，不把整个文件一次性加载到内存
- 文件修改事件包含内容 hash，不把凭据和敏感内容写进事件
- 文件删除事件包含删除前的内容 hash 和大小，不包含内容或宿主机绝对路径
- 目录创建产生 `directory.created` 事件，批量删除为每个文件产生独立的 `file.deleted` 事件
- 批量复制和移动分别产生 `file.copied` 和 `file.moved` 事件，事件只包含相对路径、哈希和大小

第一版默认拒绝跟随指向 workspace 外部的符号链接。需要共享外部目录时，用户必须显式
添加一个经过 Host 级别确认的 workspace mount。

## 6. 数据模型

第一版使用每个 Host 一个 SQLite 数据库。数据库由 Host 服务独占写入，客户端通过 API 访问。

核心表如下。

```text
hosts
projects
project_hosts
bots
bot_runs
tasks
task_dependencies
messages
artifacts
artifact_uploads
workspaces
worktrees
provider_instances
sessions
events
command_receipts
pairing_grants
remote_clients
```

重要记录都包含以下公共字段。

```text
id
created_at
updated_at
version
```

`version` 用于乐观并发控制。更新命令可以提供 `expected_version`，不匹配时返回
`conflict`，客户端必须重新读取记录后再决定是否重试。

当前本地骨架先把 Agent 运行信息保存在 `bot_runs` 的 `agent_kind`、`worktree_path` 和
`process_id` 字段中。`provider_instances`、`sessions` 以及凭据引用会在 Agent adapter 和
远程连接阶段补齐。

### 6.1 事件和投影

每个改变状态的命令在 SQLite 事务中完成以下写入。

1. 校验命令和权限
2. 检查版本和前置条件
3. 写入领域事件
4. 更新当前状态投影
5. 写入 command receipt
6. 写入需要异步执行的 outbox effect

需要在事务提交后执行的副作用存储在 `outbox_effects` 表。Effect 包含 `id`、`kind`、实体标识、
脱敏的 `payload_json`、`status`、尝试次数和错误信息，并持久化 `lease_id`、`lease_owner`、
`lease_expires_at` 与 `next_attempt_at`。状态按 `pending -> processing -> completed` 或
`failed` 变化，达到尝试上限后进入显式 `dead` 终态，租约在达到上限后丢失则进入
`needs_reconcile` 终态。Effect worker 使用带 worker ID 的原子 claim。相同 worker 在租约有效时
重复 claim 返回相同 lease 且不增加 attempts，批量大小有固定上限。只有持有当前 lease 且未过期的
worker 可以 complete 或 fail，过期 lease 的结算会被拒绝。

失败只保存固定错误 code，`failed` 的下一次 claim 由有界指数退避控制，`next_attempt_at` 不会
超过固定上限。Host 重启会清除 processing 租约并使未完成 effect 回到可恢复队列，已完成 effect
不会被重置或再次结算。恢复、claim、complete、fail、dead 和 needs_reconcile 事件只包含 effect
ID、状态、attempts、固定 code 和 UTC 时间，不包含 payload、路径、token 或底层诊断。

`GET /api/v1/outbox?status=pending&limit=50` 仅允许 `host:admin` 调用，用于受控检查和恢复诊断。

外部副作用由 effect worker 在事务提交后执行。命令确认表示意图已经持久化，不代表 Agent
已经启动或 Git 操作已经完成。

第一版保留有界事件窗口。客户端断线重连时可以从窗口内重放，超出窗口则收到完整 snapshot。

## 7. 远程协议

### 7.1 传输和认证

远程协议由 HTTP JSON 和 WebSocket 组成。默认前缀是 `/api/v1`。HTTP 远程请求使用
`Authorization: Bearer <refresh_token>`，事件流和终端 WebSocket 握手也必须带同一个请求头。
`/health` 和 `/hello` 用于服务发现。资源管理接口统一使用远程凭据和 scope 校验。

配对由安装服务的 A 主机本地发起。

```text
POST /api/v1/pair/create
POST /api/v1/pair/exchange
POST /api/v1/clients/{client_id}/revoke
POST /api/v1/connect
GET  /api/v1/snapshot?after=0
POST /api/v1/commands
GET  /api/v1/events?after=0
GET  /api/v1/outbox?status=pending&limit=50
GET  /api/v1/agents/probe?check_version=true
GET  /api/v1/worktrees/{worktree_id}/diff?max_bytes=262144
GET  /api/v1/runs/{run_id}/mcp-config
POST /api/v1/tasks/{task_id}/delivery/evaluate
PATCH /api/v1/projects/{project_id}/policy
PATCH /api/v1/projects/{project_id}/worktree-root
PATCH /api/v1/tasks/{task_id}/policy
POST /api/v1/projects/{project_id}/schedule-provision
GET  /api/v1/bots/{bot_id}/soul
PUT  /api/v1/bots/{bot_id}/soul
GET  /api/v1/bots/{bot_id}/memory
PUT  /api/v1/bots/{bot_id}/memory
POST /api/v1/bots/{bot_id}/memory/facts
GET  /api/v1/bots/{bot_id}/memory/notes?q=query&limit=50
GET  /api/v1/bots/{bot_id}/memory/notes/{topic}
PUT  /api/v1/bots/{bot_id}/memory/notes/{topic}
DELETE /api/v1/bots/{bot_id}/memory/notes/{topic}
GET  /api/v1/projects/{project_id}/tools?role=authorized_user&bot_id=uuid
POST /api/v1/projects/{project_id}/tools/call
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
PATCH /api/v1/tasks/{task_id}/assignee
GET  /api/v1/tasks/{task_id}/dependencies
POST /api/v1/tasks/{task_id}/dependencies
POST /api/v1/tasks/{task_id}/retry
WS   /api/v1/events/ws?after=0
WS   /api/v1/runs/{run_id}/terminal
```

项目和 Bot 资源读取要求 `project:read`，项目和 Bot 写入要求 `project:write`，Task 写入要求
`task:write`，Run 创建和控制要求 `run:control`，Worktree 写入要求 `project:write`。这些接口
也可以由经过配对的远程客户端调用。
项目 worktree 根目录配置使用 `project:write`，outbox effect 检查使用 `host:admin`。
适配器探测接口 `GET /api/v1/agents/probe` 需要 `host:read`，并支持 `check_version=false` 跳过版本命令。
Worktree diff 接口需要 `project:read`，返回分支、dirty 状态、相对文件列表和有界统一 diff，`max_bytes` 最大为 256 KiB。
交付策略评估接口需要 `task:write`。服务端将已认证客户端实际授予的 scope 传入策略评估，
不会信任请求体中的 scope。`apply_if_approved=true` 只在决策为 `approve` 时按
`expected_version` 原子推进 `proposed -> approved`。
项目工具目录和调用接口分别需要 `project:read` 及工具声明的 scope。工具调用必须使用
服务端认证得到的真实 scope，并再次校验 actor role、bot 和 project 归属。
`hello` 和 `connect` 的能力集合增量声明 `merge_policy`、`project_tools`、`bot_memory`、
`project_worktree_root` 与 `outbox_effects`。
同时声明 `run_mcp_config`，表示 Host 支持读取 Run 级便携 MCP 启动配置。

`pair/create` 只接受 loopback 连接，生成默认 5 分钟有效、单次使用的邀请链接。链接中的
bootstrap token 只在 fragment 中返回。Host 只保存 token 的 SHA-256 哈希。可用
`AGENTD_PUBLIC_URL` 设置邀请链接的外部基地址，Tailscale Serve 或反向代理负责 HTTPS。
`pair/exchange` 消费邀请并返回 `client_id`、`host_id`、一次性的 refresh token 和授予的 scope。
持有 `host:admin` 的客户端可以调用 revoke 立即失效远程客户端的 refresh token。

允许的 scope 是 `host:read`、`project:read`、`project:write`、`task:write`、`run:control`、
`terminal:operate`、`file:read`、`file:write` 和 `host:admin`。默认配对授予
`host:read`、`project:read`、`run:control`、`terminal:operate`。每个请求都会重新校验凭据和
scope，错误响应和日志不包含 token。

### 7.2 连接和快照

`connect` 请求使用已经交换得到的 UUID client ID。

浏览器不能给原生 WebSocket 握手设置 `Authorization` 请求头。服务提供
`POST /api/v1/ws-tickets`，请求使用 Bearer token 并声明 `kind: "events"` 或
`kind: "terminal"`。服务返回一个绑定 scope 和可选 Run ID 的一次性票据，票据有效期为 60 秒。
浏览器把票据放在 WebSocket 查询参数中，服务消费后立即删除。长期 refresh token 不进入
WebSocket URL。

```json
{
  "protocol": 1,
  "client_id": "client-uuid",
  "last_event_seq": 1842,
  "requested_scopes": []
}
```

响应包含 `host_id`、`host`、能力集合、`granted_scopes`、`last_event_seq` 和
`event_replay`。`event_replay` 为 `available` 时可以从给定序列继续接收。序列超出有界事件窗口
时返回 `snapshot_required`，客户端先获取完整快照再重新连接。

同一远程 Host 可以为同一个浏览器建立多个配对客户端。每个客户端独立保存 `granted_scopes`，
客户端切换 Host 时必须重新加载 Host-qualified snapshot，并且不能把一个 Host 的文件路径或
权限状态应用到另一个 Host。缺少 `file:write` 时目录创建、写入、删除、复制和移动均返回 403。

`snapshot` 返回 Host、项目、Bot、Task、Task dependencies、Run、Worktree、事件列表和当前客户端的 `unread_counts`。响应带有可选的 `snapshot_version`、`snapshot_seq`、`event_floor`、`event_ceiling`、`snapshot_reason` 和 `projection_flags`。floor 是最早保留事件之前的游标，ceiling 是本次读取的最高序列。`snapshot_reason` 使用 `invalid_cursor`、`cursor_too_old` 或 `cursor_ahead`。依赖关系为全量投影，未读数按 run 返回，Needs You 与 pending deliveries 只在 projection flags 中声明范围。消息和 Artifact 在快照中各自最多返回 100 条，保证快照大小有界。需要完整历史时必须使用对应分页接口，`projection_flags` 中的 `messages` 和 `artifacts` 表示这些是有界投影。旧 Host 可省略所有新增字段，客户端必须继续接受旧响应。
所有时间使用 UTC RFC 3339 字符串，所有实体 ID 使用 UUID。

能力集合包含 `file_api` 和 `artifact_api` 时，客户端可以使用项目文件和 Artifact 接口。
包含 `resumable_artifact_uploads` 时，客户端可以使用上传会话和分片续传接口。

Bot Soul 和主 Memory 读取需要 `project:read`，写入需要 `project:write`。更新请求必须携带
`protocol` 和 `expected_version`，服务在版本不匹配时返回 409。Fact 写入会按 Host 当前日期前置
一条单行事实。Notes 使用一到两个安全主题段，`GET /memory/notes` 不带 `q` 返回笔记列表，带
`q` 时搜索主 Memory 和所有 Notes，`limit` 由服务限制在 1 到 50。删除 Note 可以在查询参数或
JSON body 中传 `expected_version`。

文件 API 只接受项目根目录内的相对路径，拒绝绝对路径、`..` 穿越和符号链接。读取和写入限制
为 8 MiB UTF-8 文本。写入、删除、复制和移动请求可以带 `expected_hash`，不匹配时返回 409。
目录创建和批量文件操作使用相同的路径检查，批量操作一次最多处理 100 个文件，复制和移动默认
拒绝覆盖目标。服务使用同目录临时文件、`fsync` 和原子替换，并产生只包含路径、哈希和大小的
`file.changed`、`file.deleted`、`file.copied` 和 `file.moved` 事件，目录创建产生
`directory.created` 事件。

Bot 消息接口支持项目级和 Task 级消息。发送者和接收者如果存在，必须属于同一个项目。消息
正文会持久化并产生 `message.created` 事件，事件中不包含正文内容。
Run 对话使用 `/api/v1/runs/{run_id}/messages`，历史读取支持 `before` 消息 ID 游标、`limit` 和
`q` 正文搜索，并返回 `next_cursor` 与当前配对客户端的 `unread_count`。`POST /api/v1/runs/{run_id}/read`
记录该客户端在 Run 上的已读消息。写入消息只接受用户正文。Agent 输出由 Host 按 PTY chunk 序列写入，
客户端可以在收到 `message.created` 后重新读取历史。消息的 `source_sequence` 在同一个 Run 内唯一，
重放和重连不会重复生成聊天记录。

Artifact 下载从 Host 状态目录读取，导入只接受项目根内的相对目标路径。服务拒绝绝对路径、
`..` 穿越和符号链接，导入会创建缺失的父目录，然后使用同目录临时文件、fsync 和原子替换。

#### Run reconcile 和 Bot Run Journal

Host 等待 Agent 进程结束后，Run reconcile 将 `Exited(0)` 映射为 `completed`，将非零退出码或
进程失败映射为 `failed`，将停止映射为 `cancelled`。它先持久化 Run、Task 和 Worktree 的终态，
再调用 `record_bot_run_journal` 写入 UTC 日期主题 `journal/YYYY-MM-DD`。Journal 行包含持久化的
Task 标题、终态、受控的退出结果摘要和 `[run:<run_id>]` 标记。摘要有界且清理控制字符，只能来自
状态、Task 标题和受控结果字段，不得包含 prompt、token、绝对路径或原始 stderr。

`[run:<run_id>]` 是 Journal 的幂等键。存储在同一事务中检查标记并更新 Note 和事件，因此重复
reconcile 或重启不会为同一个 Run 产生第二行或第二个 Journal 事件。Journal 写入失败不改变已
持久化的 Run 终态，服务产生固定正文 `run error: bot_run_journal_write_failed` 的 system Run
message，并通过 `message.created` 事件通知客户端。这个错误标记同样幂等，事件和错误正文不得
包含底层存储错误、secret 或进程输出。

Agent 输出由 PTY chunk 的 `source_sequence` 逐条持久化。输出写入失败不会被静默忽略，也不会
改变 Run 的终态或停止进程输出回放。服务最多为一个 Run 写入一次固定正文
`run error: bot_run_output_write_failed` 的 system Run message，并通过 `message.created` 事件
通知客户端。可以表示时，该错误 message 的 `source_sequence` 是丢失 chunk 的序号，客户端可
据此解释消息历史中的缺口；序号超出存储范围时使用没有 `source_sequence` 的固定错误标记。
错误标记按固定正文和 Run 幂等，重放同一 chunk 不会产生第二条错误消息。输出 persister 会
继续处理后续 chunk，ProcessManager 保留的 PTY 输出仍可通过终端输出接口重放。

如果固定 system message 也无法写入，服务创建一个只包含 Run ID 和丢失序号的
`run.output-persist` operation，并将其置为 `needs_reconcile`。底层数据库错误、绝对路径、secret
和原始输出不得进入错误正文、事件、operation intent 或日志。客户端可以从错误 message、
operation 状态和 PTY 输出序号判断最后确认的输出以及需要人工处理的缺口。

### 7.3 幂等命令

命令请求包含 UUID `request_id`、命令名和 JSON `payload`。

```json
{
  "request_id": "request-uuid",
  "command": "run.input",
  "payload": {"run_id": "run-uuid", "input": "hello\\n"}
}
```

当前远程命令包括 `ping`、`snapshot`、`events.replay`、`project.schedule`、
`task.add_dependency`、`task.assign`、`run.input` 和 `run.stop`。`project.schedule` 的 payload 包含项目 ID
和 Coordinator Bot ID。服务把响应
写入 `command_receipts`。重复使用同一个 request ID 返回原响应，不重复执行副作用。

#### Operation intent 持久化

服务在启动 Agent、停止进程、Git 操作或其他外部副作用之前，先在同一 Host 的 SQLite 中写入
`operations`。`request_id` 是跨重试的幂等键。operation 记录的持久化字段如下。

| 字段 | 约定 |
| --- | --- |
| `id` | operation 的 UUID 主键 |
| `request_id` | 调用方 UUID，唯一索引，重复请求返回原记录 |
| `host_id`、`project_id`、`task_id`、`run_id` | Host 必填，其余关联按命令需要填写 |
| `kind`、`phase` | 安全的操作种类和当前阶段 |
| `intent_json` | 紧凑 JSON，最多 64 KiB，拒绝控制字符和 secret-like 字段 |
| `status` | `pending`、`running`、`succeeded`、`failed` 或 `needs_reconcile` |
| `external_ref`、`error_code` | 外部引用和机器可读错误码，不进入状态事件 |
| `attempt` | claim 次数，初始为 0 |
| `created_at`、`updated_at`、`last_heartbeat`、`version` | UTC 时间和乐观并发版本 |

新记录从 `pending`、版本 1 开始。worker 使用 expected version claim `pending`、`failed` 或
`needs_reconcile` 记录，状态变为 `running`，attempt 加一，version 加一。只有持有当前 version 的
worker 才能把 `running` 记录推进到 `succeeded`、`failed` 或 `needs_reconcile`。`failed` 和
`needs_reconcile` 可以通过下一次 claim 重试，`succeeded` 是终态。版本冲突或不允许的状态更新
不会写入状态事件。

重复 `request_id` 只有在 `kind`、`project_id`、`task_id` 和 `run_id` 全部与首次请求一致时，才使用
create-or-get 返回首次写入的 operation、intent 和状态，不新增记录或 `operation.created` 事件。若任一
字段不一致，服务返回稳定的 request-id scope conflict 错误，不执行副作用。每次成功的状态推进最多写入一个对应的 operation 事件。事件只包含 operation
ID、request ID、状态、attempt 和 version，不包含 intent JSON、external reference、错误诊断、绝对路径
或 token。拒绝的 intent 使用不回显输入内容的错误返回。

`CoordinatorScheduler` 的 caller-idempotent schedule entry point uses the
`coordinator.schedule` operation kind with `project_id` scope and an intent
containing only the project and coordinator IDs. It claims the operation with
the expected version before dispatching ready Tasks. The terminal external
reference is bounded and redacted to dispatched Task/Run IDs and fixed blocked
reason codes, so a repeated request can return the original operation and
summary without replaying dispatch or exposing task text, paths, credentials,
or provider diagnostics. A request reused with a different project or
coordinator is rejected as a request scope conflict.

### 7.4 WebSocket 事件和终端

HTTP `GET /api/v1/events?after=<seq>` 返回 `events`、`snapshot_required`、
`oldest_event_seq` 和 `last_event_seq`。游标超出保留窗口时，客户端必须先获取完整 snapshot，
再使用返回的最新序列重连。远程客户端的 `events_page` 方法继续返回原始 JSON 以保持 Rust API
兼容，`event_replay_page` 和 `replay_events` 提供带 `events`、序列范围、`snapshot_required` 与
reason 的类型安全视图。客户端不推断权威状态，缺少 reason 时按事件页内容推导空页或 snapshot，
并使用 floor 和 ceiling 区分 `cursor_too_old` 与 `cursor_ahead`，同时接受 `reason` 与
`snapshot_reason` 字段。分页重连会使用每页最后一条事件的 sequence 继续请求，
直到追上服务端返回的 `last_event_seq`。

RemoteClient 的 `reconnect` 使用有界的三次尝试和确定性的指数退避。调用方可以使用
`reconnect_with_backoff` 提供更小的尝试上限和初始退避，客户端将总尝试限制在八次，单次退避限制在
两秒。只有传输失败、408、425、429 和 5xx 响应会进入重试，401 和 403 以及其他 HTTP、协议和
响应校验错误立即返回。`snapshot_required`、`cursor_too_old` 和 `cursor_ahead` 都是成功收到的
回放结果，调用方必须按原因选择 snapshot 或重新建立游标，不能把这些结果当作传输失败重试。
客户端在拼接分页时按 sequence 丢弃已经消费的重复事件，并拒绝同一页中的倒序或缺失序列，避免
重连把同一个事件交给上层两次。重连达到页数上限时返回有限重连错误，调用方可以使用自己保存的
最后确认游标重新发起下一次重连。

#### 事件 replay 的 floor、ceiling 和兼容字段

`oldest_event_seq` 是当前保留窗口中的最小事件序列，`last_event_seq` 是当前最大事件序列。
可重放的 cursor floor 是 `oldest_event_seq - 1`。cursor 等于 floor 时可以取得最早的保留事件，
cursor 等于 `last_event_seq` 时返回空事件页，但仍返回有效的 ceiling 和
`snapshot_required: false`。空库使用 `oldest_event_seq: 0`、`last_event_seq: 0`，cursor `0` 是有效的空页。

不能重放的 cursor 必须返回 `snapshot_required: true` 和稳定的 `snapshot_reason`。低于 floor 使用
`cursor_too_old`，高于 ceiling 使用 `cursor_ahead`，负数或其他非法格式使用 `invalid_cursor`。
`snapshot_reason` 是新增的可选字段，旧客户端可以忽略它，仍按 `snapshot_required` 先获取完整 snapshot。
需要判断 floor、ceiling 或原因的调用方应使用事件页接口，不能从空事件数组推断 cursor 有效。

事件 WebSocket 首先发送 `events.ready`。之后每个领域事件使用以下包络。

```json
{
  "type": "event",
  "protocol": 1,
  "event": {
    "sequence": 1843,
    "name": "task.status_changed",
    "entity_kind": "task",
    "entity_id": "task-uuid"
  }
}
```

事件使用 SQLite 提交后的 watch 通知唤醒等待中的连接，并从最近 1024 条事件中重放。窗口外的
cursor 收到 `events.snapshot_required`，其中包含 `oldest_event_seq` 和 `last_event_seq`。
客户端收到事件后应更新本地游标并在短暂退避后重连。重连前重新申请一次性票据，不能复用已经
消费的票据。服务端事件仍然是权威状态，客户端应在重连或收到 `snapshot_required` 后重新获取
snapshot。

终端 WebSocket 支持 `?after=<sequence>`。服务先回放保留窗口中序列大于该值的 PTY 输出，
再发送实时 `process_event`。`terminal.ready` 包含本次使用的 `after` 值，客户端可以把断线前
收到的最后序列带回重连。输出窗口超出保留范围时，客户端应重新获取完整输出并重新建立基线。
客户端可
发送 JSON `input`、`resize`、`ping` 消息，也可以发送二进制输入。PTY 输出保留最近 256 KiB，
输出 chunk 带单调递增的序列号。进程停止时先等待输出读取任务排空，再发送退出事件。

## 8. Agent 适配和执行


Agent 进程由 Host 启动。每个 Run 的启动请求至少包含：

```text
host_id
project_id
task_id
bot_id
provider_instance_id
worktree_id
command
args
environment_reference
permission_mode
```

敏感环境变量通过 Host 的 secret reference 注入，不进入数据库事件、任务消息和客户端日志。

`start-agent` 请求可以增量携带 `env_secret_refs`，每一项包含环境变量名和 Host 状态目录
`secrets/` 下的 secret 名称。

```json
{
  "env_secret_refs": [
    {"env_key": "OPENAI_API_KEY", "secret_name": "openai.api-key"}
  ]
}
```

Host 只接受非空且不含 `=` 或控制字符的 `env_key`。`secret_name` 只允许 ASCII 字母、数字、
`.`、`_` 和 `-`，拒绝 `..`、路径分隔符和符号链接。Unix Host 要求 `secrets/` 为 `0700`，
secret 文件为 `0600`。读取的值只在启动进程的内存环境中存在，不能出现在 Run 响应、领域事件、
任务消息、日志或协议错误中。缺失 secret、权限过宽和非法引用都会在启动前被拒绝。

`start-agent` 请求还可以增量携带 `model` 和 `auto_attach_mcp`。`model` 只用于本次启动的
adapter launch options，不从项目配置读取。`auto_attach_mcp` 默认是 `false`，只有调用方显式
设置为 `true` 时，Host 才会读取项目 `.agentd/project.toml` 中声明的 MCP stdio 服务器。
服务器声明的 `scopes`（或 `required_scopes`）必须全部出现在当前调用方的 `granted_scopes` 中，
否则该服务器不会注入。MCP 命令、参数和生成的环境变量都不能包含 secret，缺少 scope 不会
通过事件、日志或错误泄露配置内容。

`POST /api/v1/runs/{run_id}/restart` 只能作用于已结束的 Run。服务会保留旧 Run 的历史输出，
创建一个同项目、任务、Bot 和 Worktree 的新 Run，再按 Agent adapter 启动新进程。活动 Run
必须先停止，重启不会复用旧 Run 的版本号或进程 ID。

Run 对话消息使用独立的持久化协议：

```text
GET  /api/v1/runs/{run_id}/messages
POST /api/v1/runs/{run_id}/messages
POST /api/v1/runs/{run_id}/read
```

写入请求使用 `{"protocol":1,"body":"..."}`。

消息包含 `run_id`、`role`、`body` 和可选的 `source_sequence`。客户端发送的消息只能是
`user` 角色。Host 将 Agent 的 PTY 输出按输出序列保存为 `agent` 消息，并以
`(run_id, source_sequence)` 做幂等去重。历史接口返回完整有序消息列表，`message.created`
事件只携带消息 ID 和非敏感元数据，客户端收到后重新读取历史或增量更新视图。

当前本地实现同时支持 stdin、stdout、stderr 管道和 portable-pty PTY。普通本地调试接口使用
管道，`start-agent` 使用 PTY 并支持输入和窗口调整。输出保存在有界内存日志中，通过输出接口和
终端 WebSocket 读取。进程退出后，Host 会先排空输出读取任务，再把退出码映射为 Run 的
completed、failed 或 cancelled，并写入状态事件。

执行层的 `ExecutionGuards` 是可序列化的 Host 侧配置。缺少新增字段时使用向后兼容的默认值，
保留输出窗口最多 256 KiB，硬输出上限、空闲超时和总等待超时默认关闭，stop 阶段最多等待 2 秒，
输出排空阶段最多等待 1 秒。设置硬输出上限后，管道和 PTY 在累计读取的原始输出达到上限时停止
整个 process tree，值为零时在第一个非空输出 chunk 到达时停止。空闲超时在任一输出流读取到字节时重置，
即使这些字节随后被 redaction 过滤，
总等待超时从启动开始计时并停止进程。`agentd` 启动时通过 `ProcessManager::from_environment` 读取 Host 进程的以下显式环境变量，并把
结果传给 `ProcessManager::with_guards`。值都是十进制整数，字节值使用 `*_BYTES`，时间值使用
毫秒的 `*_MS`：

```text
AGENTD_EXECUTION_OUTPUT_LIMIT_BYTES
AGENTD_EXECUTION_MAX_OUTPUT_BYTES
AGENTD_EXECUTION_IDLE_TIMEOUT_MS
AGENTD_EXECUTION_TOTAL_WAIT_TIMEOUT_MS
AGENTD_EXECUTION_STOP_TIMEOUT_MS
AGENTD_EXECUTION_OUTPUT_DRAIN_TIMEOUT_MS
```

输出窗口最多为 256 KiB，累计输出上限最多为 1 GiB，空闲和总等待超时最多为 24 小时，停止和
输出排空等待最多为 30 秒。缺少变量时使用兼容默认值，硬输出上限、空闲超时和总等待超时仍然
关闭。值为零保留执行层语义，例如零硬输出上限会在第一个非空输出 chunk 到达时停止。格式错误
或超出上限的配置会整体回退到兼容默认值。服务不会记录这些环境变量的值，命令、路径、凭据和
其他进程输入也不从项目 checkout、客户端请求或隐式配置继承。

`ProcessManager::default` 以及 `spawn_with_env_redacted_and_guards` 和
`spawn_pty_with_env_redacted_and_guards` 仍是兼容和显式配置入口，现有 legacy spawn 方法继续
使用兼容默认值。执行层的纯解析函数可以接受显式键值集合，测试不需要修改全局环境。

等待方可以使用 `wait_timeout` 或 `wait_with_cancel` 取消自己的等待而不停止进程。显式 `stop` 和
`shutdown` 可以重复调用，且不会重复发送终态。`ProcessSnapshot` 只增加字节计数、序列边界、
生命周期标志和安全的 `guard_triggered` 原因，永远不包含命令、参数、环境、工作目录、stdin、
原始输出或 secret。pipe 与 PTY 使用相同的 guard 和 drain 生命周期，平台差异只存在于已有的
Unix process-group 与 Windows process-tree/ConPTY 终止实现。

停止操作还必须满足一个有界的终止契约。`stop_timeout` 覆盖 process-tree 终止和根进程
reap 的等待，Windows 的 `taskkill /T /F` 及 PTY 原生 killer 都必须受同一个 deadline 约束，
超时后关闭 PTY 输入句柄、取消 reader 并发布 `Stopped`，不能让 shutdown 等待未受控的外部
命令。子进程已退出时，Host 先在 `output_drain_timeout` 内排空尾部输出，再关闭 reader；
排空超时也必须返回并禁止晚到的输出事件。一个 Run 的 stop 请求按进程串行化，重复 stop 或
shutdown 复用同一终态，终态只允许单向收敛一次，诊断继续只包含 PID、计数、序列和固定原因等
安全标量。

现阶段 `/start` 接口接收显式 command 和 args，方便验证本地执行链路。`/start-agent` 会根据
Bot 的 agent_kind 选择 `codex`、`claude`、`opencode`、`agy` 或 Custom command，并把由
`system_prompt`、`SOUL.md` 和 `MEMORY.md` 组合出的系统上下文以及任务提示通过 PTY stdin 注入。
主 Memory 的注入上限为 16 KiB，三者都为空时系统提示保持 `None`。远程客户端不应直接获得任意
命令执行权限。

协调工具通过项目级 MCP 服务提供给 Agent。MCP 服务只暴露当前 Run 有权限使用的项目工具，
不能绕过 Host 权限直接读任意文件或启动任意远程进程。

### 8.1 `agentd mcp` stdio 协议

Host 可以通过以下 CLI 子命令启动项目级 MCP 服务：

```text
agentd mcp --project-id <uuid> --role worker|coordinator|user
  [--bot-id <uuid>] [--scope <scope> ...] [--data-dir <dir>]
```

服务从 stdin 读取 newline-delimited JSON-RPC 2.0，请求和响应各占一行，并把响应写到 stdout。
`initialize` 返回 MCP protocol version `2024-11-05`、`tools` capability 和 `agentd` server info。
`notifications/initialized` 与 `ping` 返回空结果，通知请求不产生响应。`tools/list` 根据当前
actor 的 project、role、Bot 和 scope 返回工具目录，`tools/call` 执行工具时会再次检查这些条件，
不能依赖目录过滤绕过授权。未知工具返回 MCP tool error，格式错误、无效参数和未知方法使用标准
JSON-RPC 错误码。

MCP 工具包含 `bot.soul.read`、`bot.soul.update`、`bot.memory.read`、`bot.memory.append_fact`、
`bot.memory.search`、`bot.memory.note.list`、`bot.memory.note.read` 和 `bot.memory.note.write`。
Memory 读取使用 `project:read`，Soul 更新使用 `project:write`，主 Memory 事实和 Note 写入
使用 `task:write`，并按记录版本做乐观并发检查。工具输出会清理 Host 绝对路径、system prompt、
credential reference、token 和 secret 字段。

## 9. Task 状态机

Task 有一个 workflow status 和一个 delivery status。两者分开可以避免“代码已经完成”和
“代码已经合并”被混成一个状态。

### 9.1 Workflow status

```text
backlog
  ↓ 依赖满足并准备执行
ready
  ↓ dispatch
dispatching
  ├── 启动成功 → running
  └── 启动失败 → failed

running
  ├── Agent 需要用户输入 → waiting_user
  ├── Worker 报告完成 → review
  ├── Worker 被停止 → cancelled
  ├── Agent 出错 → failed
  └── 用户取消 → cancel_requested

waiting_user
  ├── 用户回答 → running
  └── 用户取消 → cancelled

cancel_requested
  ├── 进程停止成功 → cancelled
  ├── 停止仍在进行 → cancel_requested
  └── 停止失败 → failed

review
  ├── 需要修改 → running
  ├── 检查失败 → failed
  └── 结果被接受 → completed

failed
  ├── retry → ready
  └── archive → archived

completed
  └── archive → archived
```

### 9.2 Delivery status

```text
none
  ↓ 产生可交付结果
proposed
  ├── manual approval → approved
  ├── policy auto-approval → approved
  └── reject → rejected

approved
  ↓
merging
  ├── Git 成功 → merged
  └── Git 失败 → merge_failed

merge_failed
  ├── retry → merging
  └── reject → rejected
```

### 9.3 交付状态接口

服务通过 `POST /api/v1/tasks/{task_id}/delivery` 更新任务的 delivery status。请求包含
`expected_version` 和目标状态。服务端在事务中校验状态转移、更新任务版本、写入
`task.delivery_status_changed` 事件并返回最新任务。

只有 workflow status 为 `review` 或 `completed` 的任务可以进入 `proposed`。后续状态遵循
`proposed -> approved -> merging -> merged`。`merging` 可以进入 `merge_failed`，失败后允许
重试 `merging` 或进入 `rejected`。重复状态更新和非法转移都会返回冲突，不能产生重复事件。

`POST /api/v1/tasks/{task_id}/merge` 执行交付操作。请求包含 `expected_version` 和
`worktree_id`。服务必须验证 Worktree 属于任务、没有活动 Run、源分支与数据库记录一致，且
项目 checkout 和源 Worktree 都没有未提交修改。合并使用 `git merge --no-ff --no-edit`，冲突
时执行 `git merge --abort` 并把 delivery status 设为 `merge_failed`。
`main`、`master` 和 `trunk` 是默认受保护的目标分支。请求可以添加
`allow_protected_branch: true` 显式确认此类 merge，缺少确认时服务返回冲突且不执行 Git 操作。

`POST /api/v1/worktrees/{worktree_id}/cleanup` 是合并后的显式清理入口。服务在版本号和活动
Run 检查通过后调用 Git worktree remove，默认拒绝 dirty Worktree，force 只绕过 dirty 检查。
`POST /api/v1/projects/{project_id}/push` 显式推送项目当前分支或请求指定的分支。推送前必须
检查项目 checkout 干净，推送失败不会自动改变 delivery status，也不会自动删除 Worktree。请求
包含 `retries` 时服务最多重试五次，推送到受保护分支仍需
`allow_protected_branch: true` 显式确认。

### 9.4 合并策略

Project 和 Task 都可以配置策略。

```text
manual
auto_after_tests
auto_after_review
coordinator_decides
```

Task 的策略覆盖 Project 默认值。协调 Bot 可以提出批准建议，但最终是否执行由策略和权限
共同决定。

`POST /api/v1/tasks/{task_id}/delivery/evaluate` 用于在批准前评估策略。请求至少包含
`expected_version`，并可以提供 `project_policy`、`task_policy_override`、`tests_passed`、
`review_approved`、`coordinator_recommends_approval`、`actor_role` 和
`apply_if_approved`。服务端忽略请求体中的 scope，使用认证客户端实际授予的 scope。评估只
接受 workflow 为 `review` 或 `completed` 且 delivery 为 `proposed` 的任务，Worker 永远不能
批准交付。响应包含 `effective_policy`、`decision`、`applied` 和最新 Task。决策可以是
`approve`、`wait_for_manual_approval`、`wait_for_tests`、`wait_for_review`、
`wait_for_coordinator` 或带原因的 `deny`。设置 `apply_if_approved=true` 时，只有 `approve`
会在同一版本检查下原子推进到 `approved`，过期版本返回冲突。

Project 持久化 `merge_policy`，默认值为 `manual`。Task 持久化可选的
`merge_policy_override`，省略时继承 Project 策略。`PATCH /api/v1/projects/{project_id}/policy`
和 `PATCH /api/v1/tasks/{task_id}/policy` 都需要对应写 scope，并要求
`expected_version`。更新会在同一事务中提升版本并写入 `project.policy_updated` 或
`task.policy_updated` 事件。评估请求省略策略字段时读取数据库中的这两个值，显式提供的
字段优先。

### 9.5 状态机不变量

- 依赖未达到 `completed` 时，Task 不能进入 `dispatching`
- 一个 Task 默认只能有一个 active Run
- 一个 active Run 只能绑定一个 Worktree
- Worker 只能把自己的 Run 报告为需要审查，不能直接批准交付
- 只有协调 Bot 或具备权限的用户可以分派、取消、批准和合并
- 所有状态转移都必须在数据库事务中校验并记录事件
- 重复 request ID 不得产生重复状态转移或重复副作用
- 失去客户端连接不会自动停止 Run
- Host 重启后，未结算 Run 进入恢复流程，不能被默认为完成
- Host 恢复时，`starting`、`running`、`waiting_user` 结算为 `failed`，`cancel_requested`
  结算为 `cancelled`。关联 active Worktree 进入 `retained`，恢复事务必须幂等并写入状态事件
- `completed` 表示工作流结果被接受，`merged` 只表示交付已经进入目标分支

## 10. Worktree 生命周期

```text
created
  ↓
provisioning
  ↓
ready
  ↓
active
  ├── run finished → review
  ├── run cancelled → retained
  └── cleanup approved → removing

removing
  ├── Git 删除成功 → removed
  └── 删除失败 → retained_with_error
```

删除 worktree 不得因为客户端断线而执行。`POST /api/v1/worktrees/{worktree_id}/cleanup`
是显式清理入口，与 remove 操作共享版本号和 force 参数。默认拒绝 dirty Worktree，force 只绕过
未提交修改检查，仍然拒绝活动 Run。

当前实现会拒绝仍有 queued、starting、running、
waiting_user 或 cancel_requested Run 的 worktree。清理动作还需要确认 worktree 没有未保存的
用户修改，除非显式使用 force。用户可以选择保留 worktree 并解除 AgentD 管理。

`worktree.created` 和 `worktree.status_changed` 事件只包含 Worktree ID、项目和任务 ID、分支、
状态、版本号及时间字段。事件不包含 Host 上的绝对路径。清理完成后产生的
`worktree.status_changed` 事件可以通过事件游标重放，客户端应据此更新 Worktree 状态。

### 10.1 Worktree Diff

`GET /api/v1/worktrees/{worktree_id}/diff?max_bytes=262144` 需要 `project:read`。服务返回
版本号、Worktree ID、Project ID、可选 Task ID、当前分支、`dirty`、文件摘要和有界统一 patch。
每个文件摘要包含项目相对 `path`、Git `status`、`insertions` 和 `deletions`。`max_bytes` 默认
为 256 KiB，服务端将其限制在 256 KiB 以内，并在响应中返回实际 `bytes`、`max_bytes` 和
`truncated`。响应和错误不得泄露 Host 绝对路径。已移除的 Worktree 不提供 Diff，客户端应
重新读取 Worktree 状态。

## 10.2 Run 级 MCP 配置和 Agent 上下文

`GET /api/v1/runs/{run_id}/mcp-config` 需要 `run:control`。服务根据 Run 关联的 Project 和
Bot 生成 `RunMcpConfigResponse`，其中 `command` 固定为 `agentd`，`args` 只包含
`mcp`、Project ID、`coordinator` 或 `worker` 角色、Bot ID 和当前客户端已经授予的项目工具
scope 交集。响应不得包含 `--data-dir`、Bearer token、refresh token、secret 或 Host 绝对路径，
因此可以安全地交给外部 Agent CLI 作为 stdio MCP 启动配置。

`start-agent` 启动子进程时会注入以下非敏感环境变量：

```text
AGENTD_PROJECT_ID
AGENTD_TASK_ID
AGENTD_BOT_ID
AGENTD_RUN_ID
AGENTD_BOT_ROLE
```

显式 `env_secret_refs` 在同名键上拥有更高优先级。环境变量值只描述当前 Run 的实体 ID 和
Bot 角色，不包含凭据。

当启动请求包含 `model` 时，adapter 按其声明的 model launch option 传递模型。原生支持的
adapter 使用对应的 CLI 参数，其他 adapter 使用 `AGENTD_MODEL`。项目 MCP 服务器不会因为
存在配置文件而自动挂载，调用方必须显式设置 `auto_attach_mcp=true`，并且 Host 只向启动
计划传递满足 `granted_scopes` 的服务器。

### 10.3 Provider-neutral adapter readiness boundary

Adapter 的 launch profile 同时声明 PTY 能力和 bounded readiness policy。原生 prompt 参数的
Codex、Claude、OpenCode 和 Agy 仍按各自 profile 使用 positional 或 flag 参数，Custom CLI
可以通过 PTY stdin 发送初始输入。调用方通过 `ReadyHandshakeProfile` 和 `LaunchHandshake`
使用同一套状态机，不需要在编排层匹配 provider 名称。

Handshake 的合法顺序是 `spawned -> waiting_ready -> ready -> prompt_sent`。ready 可以由
经过 digest 的稳定 marker 或第一个有界输出建立。deadline 到期默认产生 `timeout` 和稳定
`ready_timeout_*` code，只有调用方显式选择 fallback 才会回到 `ready` 并记录 `fallback`。
在错误状态重复发送信号返回 `invalid_transition`，prompt 已发送或 timeout 后的取消也不会
伪造成功。仍在等待的 handshake 可以返回 `cancelled`，取消操作重复执行保持 cancelled 结果。

`AgentLaunchPlan::safe_json`、`LaunchReadiness::safe_json` 和 `LaunchHandshake::safe_json`
只能包含 adapter kind、safe command/profile digest、timeout 或 warning code。它们不得包含
prompt、model 值、MCP command、secret、credential 或 Host path。便携
`McpMountDescriptor` 只允许 project/run/bot ID 和 granted scope ID 进入输出。旧的 launch
plan、native MCP、model 注入和 `LaunchHandshake::transition` API 保持兼容，新调用方可以使用
profile-backed handshake 入口。

## 11. 项目控制工具

协调 Bot 和 Worker Bot 通过 MCP 获得项目范围内的工具。

```text
project.read
bot.list
task.list
task.create
task.assign
task.update
task.add_dependency
project.schedule
message.send
artifact.publish
worktree.diff
run.status
run.request_input
human.ask
task.merge
project.push
worktree.cleanup
```

高权限工具，例如合并、推送、删除 worktree、修改远程 Host 或读取 secret，必须额外声明
scope。工具列表隐藏不等于权限检查，Host handler 必须在执行时再次检查。
工具目录通过 `GET /api/v1/projects/{project_id}/tools` 提供，调用通过
`POST /api/v1/projects/{project_id}/tools/call` 执行。Worker 不能执行 coordinator 或用户专属
工具，跨项目资源和缺少 scope 的请求都必须拒绝。

### 11.1 项目编排和 Coordinator 调度

`task_dependencies` 保存项目内的有向依赖边。添加依赖时服务端在同一个 SQLite 事务中验证
任务归属、拒绝自依赖和环路，并记录 `task.dependency_added` 事件。任务进入 `ready` 和
Coordinator 调度都再次检查依赖，只有所有依赖处于 `completed` 或 `archived` 才能继续。

`project.schedule` command 需要 `project_id` 和 `coordinator_bot_id`，并使用调用方的 request ID
保存 receipt。Coordinator Bot 由 Bot 的 `role == "coordinator"` 标识。调度器只处理 ready 任务，
`task.assign` 使用任务版本号设置或清除 Worker Bot。调度器要求任务已经分配 Worker Bot，原子地把任务推进到 `dispatching` 并创建一个 queued Run。已有
active Run、没有 assignee 或依赖未完成的任务进入 `blocked`，不会创建第二个 Run。Run 启动时
任务进入 `running`，进程正常结束进入 `review`，失败进入 `failed`。

`POST /api/v1/projects/{project_id}/schedule-provision` 需要 `task:write` 和 `project:write`，
请求包含 `coordinator_bot_id`，可选 `base_branch` 和 `auto_create_worktree`（默认 `true`）。
服务先调用同一 CoordinatorScheduler，再为每个新 queued Run 按 Worktree 目录规则创建、记录并
绑定 Worktree。每个 dispatch 都会保留独立的 `worktree_error` 诊断，因此单个 Git 失败不会
回滚其他任务的已持久化调度状态。`auto_create_worktree=false` 时只执行调度，不调用 Git。

`POST /api/v1/tasks/{task_id}/retry` 需要 `task:write` 和 `expected_version`，只接受 `failed`
任务并按状态机原子推进到 `ready`。`cancelled` 不允许直接重试到 `ready`，必须先经过合法的
取消后续流程。

## 12. Rust workspace 规划

```text
crates/
├── protocol       # HTTP、WebSocket、版本化 DTO
├── domain         # Project、Bot、Task、Run 和状态机
├── storage        # SQLite、迁移、事件和 outbox
├── adapters       # Codex、Claude、OpenCode、Agy 和 custom CLI
├── execution      # 进程、PTY、日志和恢复
├── worktrees      # Git worktree 和分支生命周期
├── orchestration  # 协调 Bot、任务图和项目工具
├── remote         # 配对、远程连接、重连和事件同步
├── server         # Axum API、WebSocket 和静态资源
└── cli            # agentd 命令行
```

第一版可以使用 Tokio、Axum、Serde、SQLite 和 Git 命令行。只有在实际性能或能力需求出现
时才引入更重的基础设施。

执行诊断的 `ProcessSnapshot` 可包含安全的 `process_tree` 身份。该身份只记录根 OS PID、
Unix process-group ID，以及 Windows descendant/job 的不透明标识（均为可选字段），不包含
命令、参数、环境、路径或 secret。pipe 与 PTY 使用同一身份抽象终止 descendant tree。

### 12.1 x86_64 构建和 CI 契约

支持的正式主机目标固定为 Linux `x86_64-unknown-linux-gnu` 和 Windows
`x86_64-pc-windows-msvc`。GitHub Actions 的 CI 使用同一矩阵分别运行工作区检查、Clippy、测试
和聊天状态 JavaScript 测试。Linux 还运行 `cargo fmt --all -- --check`，Windows 使用 MSVC
目标运行 `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`。

Release workflow 必须使用与 CI 相同的两个目标三元组，并将资产命名为
`agentd-x86_64-unknown-linux-gnu` 与 `agentd-x86_64-pc-windows-msvc.exe`，每个资产旁边提供
`.sha256` 校验文件。Rust toolchain 使用 stable，Windows runner 需要 `clippy` 组件和 Node.js 20。
其他架构或平台不是 v0.1 的 CI 门禁目标。

## 13. 验证计划

实现顺序建议如下。

1. 领域模型和 Task 状态机纯单元测试
2. SQLite 迁移、事件、receipt 和 outbox
3. 本地 custom CLI 的 PTY Run
4. Codex、Claude、OpenCode、Agy 适配器探测和启动
5. Git worktree 生命周期
6. HTTP 命令 API 和 WebSocket 事件重放
7. 配对、scope 和撤销
8. 两个本机 agentd 实例的远程集成测试
9. Tailscale Serve 下的手工连通性验证

需要覆盖的故障场景包括：

- 客户端在命令确认后立即断线
- 同一个 request ID 重复发送
- WebSocket 断线后从旧 seq 重连
- 事件窗口已无法覆盖请求的 seq
- Agent 进程退出但 Run 状态未结算
- Git worktree 创建中途失败
- 远程 Host 重启
- Host 启动恢复未结算 Run、Task 和 Worktree
- 配对 token 过期或重复使用
- 权限撤销后已有连接仍然存活
- 文件内容 hash 冲突

## 14. 参考资料

- [Orca 文档](https://orca.dev/docs)
- [Orca SSH worktrees](https://orca.dev/docs/ssh)
- [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve)
- [Tailscale 机器共享](https://tailscale.com/docs/features/sharing)
- [T3 Code architecture](https://github.com/livemapai/t3code/blob/livemap/docs/internals/01_architecture.md)

### Protocol v1 correlation DTO compatibility

Remote typed correlation projections are additive DTOs. `CommandResponseDto`, `EventEnvelopeDto`, and delivery/decision DTOs accept missing correlation metadata for legacy Hosts and ignore unknown fields. The server-side protocol model remains unchanged in v1, so these fields are available through typed remote projections without changing existing endpoints or wire construction APIs. Debug output exposes only scalar status fields and opaque IDs, while payload values are intentionally omitted.

### Protocol v1 typed connect and snapshot compatibility

`ConnectResponse` and `SnapshotResponse` retain their legacy JSON fields. Clients may
use typed DTOs with additive optional fields including `snapshot_seq`,
`snapshot_version`, `oldest_event_seq`, `event_floor`, `event_ceiling`,
`snapshot_required`, `projection_flags`, and host-qualified capability entries.
`last_event_seq` remains the legacy ceiling field. Unknown fields are ignored for
forward compatibility and omitted optional fields use safe defaults. Typed clients validate protocol version
and non-negative sequence values, and reject inconsistent floor, oldest, ceiling, or
snapshot sequence values.

The snapshot projection flags are explicit and stable. A complete v1 snapshot lists
`projects`, `bots`, `tasks`, `dependencies`, `runs`, `worktrees`, `messages`,
`artifacts`, `events`, and `unread_counts`. Task dependencies are returned as a
bounded ID projection. Messages and artifacts keep their existing snapshot fields
for compatibility, while their full content continues to use the existing paginated
APIs.

`event_floor` and `event_ceiling` are copied from the same storage event-window
read used to populate the snapshot. `event_floor` is the cursor immediately before
`oldest_event_seq`, while `event_ceiling` is equal to `last_event_seq`. Empty storage
returns zero for all four sequence fields. Stale or ahead cursors return an empty
event projection with `snapshot_required: true` and the authoritative floor and
ceiling so clients can fetch a fresh snapshot without treating the cursor as a
successful replay.

Snapshot metadata and projection flags contain only protocol names and sequence
numbers. The additive contract does not add secrets, credentials, prompts, or
absolute host paths. Bot prompt and memory fields are excluded from the bot summary,
and sensitive values must continue to use their existing scoped APIs.

### Delivery and human decision persistence

Message deliveries are keyed by a caller request ID and are created idempotently. Their
references must belong to the same project. Delivery transitions are persisted with an
optimistic version and emit redacted lifecycle events. Attempts increment the version.
Human decisions persist pending, answered, expired, and cancelled states. Creation is
idempotent by caller request ID. Answers, cancellation, and expiration require an actor
and request identity, enforce optimistic versions, and emit redacted lifecycle events.

The authenticated HTTP surface exposes these lifecycles through
`POST|GET /api/v1/projects/{project_id}/deliveries`, `GET /api/v1/deliveries/{delivery_id}`
and `POST /api/v1/deliveries/{delivery_id}/transition`. Delivery run binding and retry
attempts use the additive `bind-run` and `attempt` endpoints. Human decisions use
`POST|GET /api/v1/projects/{project_id}/decisions`, `GET /api/v1/decisions/{decision_id}`
and the `answer`, `cancel`, and `expire` endpoints. Every mutation carries a caller
`request_id`; decision mutations also carry `actor_id` and an expected version. The
RemoteClient retains Value-returning helpers and provides `_typed` variants for the
same routes. Reads require `project:read` (or the dedicated read scope), while writes
require `task:write`/`project:write` (or the dedicated lifecycle scope), and all
project-qualified views reject cross-project references.

### Mention delivery planning and persistence

Chat mention handling has a pure planning step and a small trait-backed
application step. The planner accepts the project and message IDs, resolved or
unknown mention targets, a wake policy per target, and the current active-run,
dependency, permission, and task-creation context. Unknown mentions remain
`unknown_mention` receipts and never create a `message_delivery` row. Repeated
targets in one plan are represented by one delivery identity, and a repeated
message target reuses the existing identity.

The application step derives a stable per-target request ID from the caller
request ID, message ID, Bot ID, and optional Task ID. It calls the storage
create-or-reuse boundary with IDs only. A repeated request ID or a retry returns
the original delivery ID, and a duplicate message target does not create a
second row. The orchestration layer does not start a process, select a provider,
create a Task, or create a Run as part of this step. Those effects remain the
responsibility of the normal scheduler and agent adapter boundaries.

Each target returns a bounded receipt containing IDs, an action, a stable code,
and whether the delivery identity was reused. The stable codes include
`active_run`, `dependencies_blocked`, `permission_denied`, `policy_never`,
`missing_task`, and `task_creation_denied`. A delivery receipt means only that
the delivery intent was persisted or an existing intent was found. It does not
mean that a Task was created, a Run was queued or started, or a provider
process has completed any work. Receipts and lifecycle events omit message
text, mention syntax, prompts, paths, credentials, provider diagnostics, and
process details.

`StartAgentRunRequest` and the RemoteClient launch helpers also accept an optional
`request_id`. Its omission preserves the legacy launch JSON, while supplying it lets a
caller correlate one launch intent without changing provider arguments or exposing
host paths or credentials.

## 15. Operation intents and crash recovery

外部副作用命令先以 caller supplied request ID 写入 operation intent，再以
expected version claim。claim 成功后才允许执行 Git、进程或 worktree 副作用，
并通过 succeed、fail 或 needs_reconcile 结算。重复 request ID 返回已有 operation
和 command receipt，不重新执行副作用。Host 重启时保留 pending、running 和
needs_reconcile 记录，协调器依据当前领域状态决定完成、失败或保持待人工处理，
不会从不确定状态自动重新 spawn、merge 或 push。

### 15.1 Run and terminal side effects

Run start、start-agent、restart 和 stop，以及 terminal attach 和 terminal stop
都使用同一套 operation intent。HTTP 请求可以在 JSON 中提供 `request_id`，也可以通过
`X-Request-Id` 或 `Idempotency-Key` 提供。成功的重复请求返回相同的 operation receipt，
不会再次启动进程或重复停止进程。没有提供 request ID 的旧客户端仍可调用接口，但不能获得
跨请求的幂等保证。

Run start intent 只记录 Run ID、PTY 标志和参数数量。它不记录命令文本、环境值、secret
引用、工作目录或 provider 诊断。进程启动失败会以固定的机器错误码结算，操作系统错误文本
不进入响应、事件或日志。进程已经启动而 Run 状态、订阅或 operation 结算写入失败时，操作
进入 `needs_reconcile`，服务不会猜测进程是否已停止，也不会自动重启。

Run stop 先持久化 `CancelRequested`，再调用进程管理器。进程不存在、停止结果不确定或取消
状态无法结算时，operation 进入 `needs_reconcile`。已经处于终态的 Run 仍会写入幂等成功
receipt。restart 在创建 replacement Run 前写入 intent，重复请求只返回首次 replacement
的 receipt。崩溃窗口中已有 queued replacement 时，服务保持不确定状态并等待显式 retry 或
人工 reconcile，不会创建第二个 Run。

Terminal attach 在 websocket upgrade 前写入并 claim intent。`after` 游标随 intent 和
`terminal.ready` 返回，重连只回放游标后的 PTY 输出。断开 terminal websocket 不停止 Run。
Terminal stop 消息沿用 Run stop 的 intent 和结算规则。attach、stop 或进程 waiter 发现
进程已经从本地进程管理器丢失时，只记录 `needs_reconcile` 并发送固定脱敏错误。reconcile
只推进已存在 terminal process 的状态和输出游标，不调用 spawn。

服务启动时先把未结算 Run 交给存储恢复，再为原本活跃的 Run 写入 `run.recovery`
`needs_reconcile` operation。启动路径不会根据旧的 command、args、environment 或 worktree
路径重新构造 launch plan，也不会自动创建 replacement Run。协调器或用户必须明确决定
失败、停止、重试或保持待处理状态。

### Bot memory proposals

The additive memory_proposals contract stores bounded redacted proposals with stable IDs, source markers, hashes, request IDs, optimistic versions, timestamps, and suggested, accepted, rejected, or superseded states. Creation is idempotent by request ID and rejects scope conflicts. Transitions require expected versions, emit redacted events, and acceptance appends content to versioned bot memory transactionally with provenance.

The authenticated HTTP surface exposes this lifecycle through
`GET|POST /api/v1/projects/{project_id}/memory-proposals`,
`GET /api/v1/memory-proposals/{proposal_id}`, and
`POST /api/v1/memory-proposals/{proposal_id}/accept`, `reject`, or `supersede`.
Project list and get requests require `project:read`. Creation and state transitions
require `project:write` or `run:control`. Every request is authenticated and the
proposal host, project, bot, task, and run references are checked before storage is
called. A run reference must use the proposal bot and task references when those
references are supplied.

Create and transition bodies carry a UUID `request_id`. Transitions also carry a
positive `expected_version`, which is passed to storage. A repeated create returns
the original proposal for the same request scope. A repeated transition returns the
original operation result without appending memory a second time. Mutation responses
include `operation_id`, `request_id`, protocol version, and a bounded proposal DTO.
For creation, `operation_id` is the stable proposal ID because creation is committed
as one storage transaction. Transition operation IDs identify the persisted
operation intent.

List responses omit proposal content by default. An authorized get request includes
content by default and accepts `include_content=false` to request a redacted DTO.
Content, source text, and other unbounded input are sanitized and bounded before
they enter a response. Lifecycle errors only expose safe version or request-scope
conflict details. Proposal lifecycle events contain IDs, project and bot references,
state, and version, and never contain proposal content.

### Mention dispatch execution contract

Mention delivery application persists a delivery intent before dispatch. The
orchestration executor receives the resolved decision and returns one bounded
operation receipt containing an opaque operation ID, optional task/run IDs, and
whether the intent was reused. Executors enforce project/task owner,
permission, dependency, and active-run checks atomically. A retry is explicit
and reuses the delivery/request identity, so an active ordinary Run never
causes a second Run and local timers do not complete pending delivery.
