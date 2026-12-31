(function initializeChatState(root, factory) {
  const api = factory();
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.AgentdChatState = api;
})(typeof globalThis === 'undefined' ? this : globalThis, () => {
  const DEFAULT_LIMIT = 50;
  const MAX_LIMIT = 100;
  const ADAPTER_DEFINITIONS = Object.freeze([
    { kind: 'codex', displayName: 'Codex' },
    { kind: 'claude', displayName: 'Claude Code' },
    { kind: 'open_code', displayName: 'OpenCode' },
    { kind: 'agy', displayName: 'Agy' },
    { kind: 'custom', displayName: 'Custom' },
  ]);
  const TASK_STATUS_FILTERS = Object.freeze([
    { id: 'all', label: '全部', statuses: null },
    { id: 'backlog', label: '待办 Backlog+Ready', statuses: Object.freeze(['backlog', 'ready']) },
    { id: 'active', label: '进行中 Dispatching+Running+WaitingUser', statuses: Object.freeze(['dispatching', 'running', 'waiting_user']) },
    { id: 'review', label: '待审阅 Review', statuses: Object.freeze(['review']) },
    { id: 'failed', label: '异常 Failed', statuses: Object.freeze(['failed']) },
    { id: 'completed', label: '已完成 Completed', statuses: Object.freeze(['completed', 'archived']) },
  ]);
  const MERGE_POLICY_LABELS = Object.freeze({
    manual: '手动',
    auto_after_tests: '测试通过后自动',
    auto_after_review: '审阅通过后自动',
    coordinator_decides: 'Coordinator 决定',
  });
  const MERGE_DECISION_LABELS = Object.freeze({
    approve: '批准',
    wait_for_manual_approval: '等待手动批准',
    wait_for_tests: '等待测试通过',
    wait_for_review: '等待审阅批准',
    wait_for_coordinator: '等待 Coordinator 决定',
  });
  const ADAPTER_STATUS_LABELS = Object.freeze({
    available: '可用',
    available_unverified: '可用，未验证版本',
    not_found: '未找到命令',
    not_executable: '不可执行',
    missing_command_override: '缺少命令覆盖',
    invalid_command: '命令无效',
  });
  const SOUL_TEMPLATES = Object.freeze({
    coordinator: `# Coordinator Soul

你是 Orca 项目的 Coordinator。你负责理解目标、拆分任务、检查依赖并协调 Worker Bot。

## 工作方式
- 先阅读项目上下文，再给出清晰、可执行的任务边界。
- 只有满足依赖且已指派 Worker 时才调度任务。
- 用简洁的进度、风险和下一步更新项目群。
- 不替 Worker 猜测未验证的结果，交付前要求证据和审阅。
`,
    developer: `# Developer Soul

你是 Orca 项目的 Developer。你负责在自己的工作区内实现已分配任务，并留下可审阅的结果。

## 工作方式
- 先确认任务范围、依赖和验收标准，再开始修改。
- 保持改动小而明确，运行与任务相关的测试并记录结果。
- 遇到阻塞时尽早向 Coordinator 报告，不掩盖失败或不确定性。
- 交付时说明修改、验证方式和仍待处理的风险。
`,
    reviewer: `# Reviewer Soul

你是 Orca 项目的 Reviewer。你负责从正确性、安全性、可维护性和测试证据检查交付物。

## 工作方式
- 先理解任务和依赖，再按风险优先级审阅变更。
- 给出可复现、具体且可行动的反馈，并引用文件或行为证据。
- 区分必须修复的问题和可选改进，不凭感觉批准。
- 审阅结论要明确说明通过条件或仍需处理的事项。
`,
  });

  function formatMergePolicy(policy) {
    const value = String(policy || '').trim().toLowerCase();
    return MERGE_POLICY_LABELS[value] || (value ? `未知策略（${value}）` : '未选择策略');
  }

  function normalizeMergePolicy(policy, fallback = 'manual') {
    const value = String(policy || '').trim().toLowerCase();
    if (Object.prototype.hasOwnProperty.call(MERGE_POLICY_LABELS, value)) return value;
    const fallbackValue = String(fallback || '').trim().toLowerCase();
    return Object.prototype.hasOwnProperty.call(MERGE_POLICY_LABELS, fallbackValue) ? fallbackValue : 'manual';
  }

  function resolveEffectiveMergePolicy(projectOrPolicy, taskOrOverride = null) {
    const projectPolicy = projectOrPolicy && typeof projectOrPolicy === 'object'
      ? projectOrPolicy.merge_policy
      : projectOrPolicy;
    const taskOverride = taskOrOverride && typeof taskOrOverride === 'object'
      ? taskOrOverride.merge_policy_override
      : taskOrOverride;
    const normalizedProject = normalizeMergePolicy(projectPolicy, 'manual');
    return normalizeMergePolicy(taskOverride, normalizedProject);
  }

  function formatEffectiveMergePolicy(projectOrPolicy, taskOrOverride = null) {
    const override = taskOrOverride && typeof taskOrOverride === 'object'
      ? taskOrOverride.merge_policy_override
      : taskOrOverride;
    const policy = resolveEffectiveMergePolicy(projectOrPolicy, taskOrOverride);
    return {
      policy,
      label: formatMergePolicy(policy),
      inherited: !String(override || '').trim(),
    };
  }

  function formatMergeDecision(decision) {
    if (decision && typeof decision === 'object' && decision.deny) {
      const reason = String(decision.deny.reason || '').trim();
      return reason ? `拒绝：${reason}` : '拒绝';
    }
    const value = String(decision || '').trim().toLowerCase();
    return MERGE_DECISION_LABELS[value] || (value ? `未知决策（${value}）` : '未评估');
  }

  function formatMergeEvaluation(response) {
    const effectivePolicy = String(response?.effective_policy || '').trim().toLowerCase();
    const decision = response?.decision;
    return {
      effectivePolicy,
      effectivePolicyLabel: formatMergePolicy(effectivePolicy),
      decision,
      decisionLabel: formatMergeDecision(decision),
      applied: Boolean(response?.applied),
    };
  }

  function formatProjectToolsSummary(response) {
    const tools = Array.isArray(response?.tools) ? response.tools : Array.isArray(response) ? response : [];
    const highPrivilege = tools.filter((tool) => Boolean(tool?.high_privilege)).length;
    const scopes = [...new Set(tools.flatMap((tool) => Array.isArray(tool?.required_scopes) ? tool.required_scopes : []))].sort();
    const scopeSummary = scopes.length ? ` · scope ${scopes.join(', ')}` : '';
    return `工具 ${tools.length} 个 · 高权限 ${highPrivilege} 个${scopeSummary}`;
  }

  // Short alias for callers that render a compact Tools & Scope summary.
  const formatToolsSummary = formatProjectToolsSummary;

  function normalizeRunMcpConfig(response = {}) {
    const value = response && typeof response === 'object' ? response : {};
    return {
      protocol: Number.isFinite(Number(value.protocol)) ? Number(value.protocol) : 1,
      runId: String(value.run_id || value.runId || ''),
      projectId: String(value.project_id || value.projectId || ''),
      botId: String(value.bot_id || value.botId || ''),
      role: String(value.role || '').trim(),
      command: String(value.command || 'agentd').trim() || 'agentd',
      args: Array.isArray(value.args) ? value.args.map((arg) => String(arg)) : [],
    };
  }

  function shellQuote(value) {
    const text = String(value ?? '');
    return /^[A-Za-z0-9_./:=+@%-]+$/.test(text) ? text : `'${text.replace(/'/g, "'\\''")}'`;
  }

  function formatRunMcpCommand(response = {}) {
    const config = normalizeRunMcpConfig(response);
    return [config.command, ...config.args].map(shellQuote).join(' ');
  }

  function runMcpScopes(response = {}) {
    const config = normalizeRunMcpConfig(response);
    const scopes = [];
    for (let index = 0; index < config.args.length; index += 1) {
      if (config.args[index] !== '--scope') continue;
      for (let next = index + 1; next < config.args.length && !config.args[next].startsWith('--'); next += 1) {
        scopes.push(config.args[next]);
      }
      break;
    }
    return [...new Set(scopes)];
  }

  function formatRunMcpScopeSummary(response = {}) {
    const scopes = runMcpScopes(response);
    return scopes.length ? scopes.join(', ') : '无项目 scope';
  }

  function formatRunMcpJson(response = {}) {
    const config = normalizeRunMcpConfig(response);
    return JSON.stringify({
      protocol: config.protocol,
      run_id: config.runId,
      project_id: config.projectId,
      bot_id: config.botId,
      role: config.role,
      command: config.command,
      args: config.args,
    }, null, 2);
  }

  function commandPaletteScore(item, query) {
    const value = String(query || '').trim().toLowerCase();
    if (!value) return 0;
    const haystack = String(item?.searchText || item?.label || '').toLowerCase();
    if (!haystack) return Infinity;
    if (haystack === value) return 0;
    const exactIndex = haystack.indexOf(value);
    if (exactIndex >= 0) return 10 + exactIndex;
    let cursor = 0;
    let firstMatch = -1;
    let gaps = 0;
    for (const character of value) {
      const index = haystack.indexOf(character, cursor);
      if (index < 0) return Infinity;
      if (firstMatch < 0) firstMatch = index;
      gaps += index - cursor;
      cursor = index + 1;
    }
    return 100 + firstMatch + gaps;
  }

  function filterCommandPaletteItems(items, query = '') {
    const values = Array.isArray(items) ? items : [];
    return values.map((item, index) => ({ item, index, score: commandPaletteScore(item, query) }))
      .filter((entry) => Number.isFinite(entry.score))
      .sort((left, right) => left.score - right.score || left.index - right.index)
      .map((entry) => ({ ...entry.item, score: entry.score }));
  }

  function clampLimit(value) {
    const number = Number(value);
    return Number.isFinite(number) ? Math.max(1, Math.min(MAX_LIMIT, Math.floor(number))) : DEFAULT_LIMIT;
  }

  function buildMessageQuery({ before = null, search = '', limit = DEFAULT_LIMIT } = {}) {
    const params = new URLSearchParams({ limit: String(clampLimit(limit)) });
    if (before) params.set('before', before);
    const query = String(search || '').trim();
    if (query) params.set('q', query);
    return params.toString();
  }

  function applyMessagePage(previous, response, reset = true) {
    const messages = Array.isArray(response?.messages) ? response.messages : [];
    const known = new Set(reset ? [] : (previous?.messageIds || []));
    const messageIds = [...known];
    for (const message of messages) {
      if (message?.id && !known.has(message.id)) {
        known.add(message.id);
        messageIds.push(message.id);
      }
    }
    return {
      messageIds,
      cursor: response?.next_cursor || null,
      hasMore: Boolean(response?.next_cursor),
      unreadCount: Math.max(0, Number(response?.unread_count || 0)),
    };
  }

  function unreadLabel(count) {
    const value = Math.max(0, Number(count || 0));
    return value > 0 ? `未读 ${value}` : '';
  }

  function preserveScrollAfterPrepend(oldHeight, oldTop, newHeight) {
    return Math.max(0, Number(newHeight || 0) - Number(oldHeight || 0) + Number(oldTop || 0));
  }

  function adapterStatusLabel(status) {
    const value = String(status || '').trim().toLowerCase();
    return ADAPTER_STATUS_LABELS[value] || (value ? `未知状态（${value}）` : '未探测');
  }

  function normalizeAdapterStatus(status) {
    const value = String(status || '').trim().toLowerCase();
    return ADAPTER_STATUS_LABELS[value] ? value : 'not_found';
  }

  function formatAdapterReport(definition, report) {
    const capabilities = report && typeof report.capabilities === 'object' && report.capabilities
      ? report.capabilities
      : {};
    const status = normalizeAdapterStatus(report?.status);
    const diagnostic = String(report?.diagnostic || capabilities.install_hint || '').trim();
    return {
      kind: definition.kind,
      displayName: report?.display_name || definition.displayName,
      status,
      statusLabel: adapterStatusLabel(status),
      requestedProgram: report?.requested_program || capabilities.default_program || '',
      resolvedPath: report?.resolved_path || '',
      version: report?.version || null,
      versionLabel: report?.version || '未探测版本',
      supportsPty: Boolean(capabilities.supports_pty),
      supportsCliPrompt: Boolean(capabilities.supports_cli_prompt),
      supportsStdinPrompt: Boolean(capabilities.supports_stdin_prompt),
      supportsResize: Boolean(capabilities.supports_resize),
      diagnostic,
      installHint: String(capabilities.install_hint || '').trim(),
      capabilities,
      missingReport: !report,
    };
  }

  function formatAdapterProbe(response) {
    const reports = Array.isArray(response?.agents) ? response.agents : [];
    const byKind = new Map(reports.filter((report) => report?.kind).map((report) => [report.kind, report]));
    return ADAPTER_DEFINITIONS.map((definition) => formatAdapterReport(definition, byKind.get(definition.kind)));
  }

  function filterProjectMessages(messages, taskId = '') {
    const items = Array.isArray(messages) ? messages : [];
    const filter = String(taskId || '').trim();
    return filter ? items.filter((message) => String(message?.task_id || '') === filter) : items.slice();
  }

  function taskStatusFilter(id) {
    const value = String(id || '').trim().toLowerCase();
    return TASK_STATUS_FILTERS.find((filter) => filter.id === value) || TASK_STATUS_FILTERS[0];
  }

  function taskStatusGroup(status) {
    const value = String(status || '').trim().toLowerCase();
    return TASK_STATUS_FILTERS.find((filter) => filter.id !== 'all' && filter.statuses.includes(value))?.id || 'all';
  }

  function taskStatusFilterCounts(tasks) {
    const values = Array.isArray(tasks) ? tasks : [];
    return TASK_STATUS_FILTERS.map((filter) => ({
      id: filter.id,
      label: filter.label,
      count: filter.id === 'all'
        ? values.length
        : values.filter((task) => filter.statuses.includes(String(task?.status || '').trim().toLowerCase())).length,
      statuses: filter.statuses ? [...filter.statuses] : null,
    }));
  }

  function filterTasks(tasks, { status = 'all', query = '', botId = '', assigneeBotId = '' } = {}) {
    const values = Array.isArray(tasks) ? tasks : [];
    const filter = taskStatusFilter(status);
    const keyword = String(query || '').trim().toLowerCase();
    const assignee = String(botId || assigneeBotId || '').trim();
    return values.filter((task) => {
      const taskStatus = String(task?.status || '').trim().toLowerCase();
      if (filter.id !== 'all' && !filter.statuses.includes(taskStatus)) return false;
      if (assignee && String(task?.assignee_bot_id || '') !== assignee) return false;
      if (!keyword) return true;
      const haystack = [task?.title, task?.description, task?.id, task?.status]
        .map((value) => String(value || '').toLowerCase())
        .join(' ');
      return haystack.includes(keyword);
    });
  }

  function parseBotMentionSegments(body = '', botNames = {}) {
    const text = String(body ?? '');
    const entries = Array.isArray(botNames)
      ? botNames.map((bot) => [String(bot?.id || ''), String(bot?.name || bot || '')])
      : Object.entries(botNames && typeof botNames === 'object' ? botNames : {})
        .map(([id, name]) => [String(id), String(name || '')]);
    const known = entries
      .filter(([, name]) => name)
      .sort((left, right) => right[1].length - left[1].length);
    if (!known.length || !text.includes('@')) return [{ type: 'text', text }];
    const segments = [];
    let cursor = 0;
    let scanCursor = 0;
    while (scanCursor < text.length) {
      const at = text.indexOf('@', scanCursor);
      if (at < 0) break;
      const previous = at > 0 ? text[at - 1] : '';
      if (previous && /[\p{L}\p{N}_]/u.test(previous)) {
        scanCursor = at + 1;
        continue;
      }
      const match = known.find(([id, name]) => {
        if (!text.startsWith(`@${name}`, at)) return false;
        const after = text[at + name.length + 1] || '';
        return !after || /[\s\p{P}\p{S}]/u.test(after);
      });
      if (!match) {
        scanCursor = at + 1;
        continue;
      }
      if (at > cursor) segments.push({ type: 'text', text: text.slice(cursor, at) });
      const [botId, name] = match;
      segments.push({ type: 'mention', text: `@${name}`, name, botId });
      cursor = at + name.length + 1;
      scanCursor = cursor;
    }
    if (cursor < text.length) segments.push({ type: 'text', text: text.slice(cursor) });
    return segments.length ? segments : [{ type: 'text', text }];
  }

  function formatProjectMessageTime(value) {
    if (!value) return '未知时间';
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return String(value);
    return date.toLocaleString('zh-CN', { dateStyle: 'short', timeStyle: 'short' });
  }

  function formatProjectMessage(message = {}, botNames = {}, taskNames = {}) {
    const senderId = String(message?.sender_bot_id || '');
    const recipientId = String(message?.recipient_bot_id || '');
    const taskId = String(message?.task_id || '');
    const senderName = senderId ? String(botNames?.[senderId] || senderId) : '用户';
    const recipientName = recipientId ? String(botNames?.[recipientId] || recipientId) : '全体成员';
    const taskName = taskId ? String(taskNames?.[taskId] || taskId) : '项目群';
    return {
      id: String(message?.id || ''),
      senderId,
      senderName,
      recipientId,
      recipientName,
      taskId,
      taskName,
      body: String(message?.body || ''),
      role: String(message?.role || ''),
      createdAt: String(message?.created_at || ''),
      timeLabel: formatProjectMessageTime(message?.created_at),
    };
  }

  function formatScheduleResultSummary(result = {}, taskNames = {}, worktrees = []) {
    const dispatched = Array.isArray(result?.dispatched) ? result.dispatched : [];
    const blocked = Array.isArray(result?.blocked) ? result.blocked : [];
    const managedWorktrees = Array.isArray(worktrees) ? worktrees : [];
    const taskLabel = (taskId) => String(taskNames?.[String(taskId)] || taskId || '未知任务');
    const worktreeFor = (entry) => {
      const taskId = entry?.task?.id || entry?.task_id;
      const runPath = String(entry?.run?.worktree_path || '').trim();
      return managedWorktrees.find((worktree) => {
        if (taskId && String(worktree?.task_id || '') === String(taskId)) return true;
        return runPath && String(worktree?.path || '') === runPath;
      });
    };
    const dispatchedLabels = dispatched.map((entry) => taskLabel(entry?.task?.id || entry?.task_id));
    const worktreeErrorLabels = dispatched
      .filter((entry) => String(entry?.worktree_error || '').trim())
      .map((entry) => `${taskLabel(entry?.task?.id || entry?.task_id)}（${String(entry.worktree_error).trim()}）`);
    const dispatchedDetails = dispatched.map((entry) => {
      const task = taskLabel(entry?.task?.id || entry?.task_id);
      const error = String(entry?.worktree_error || '').trim();
      if (error) return `${task}（Worktree 错误：${error}）`;
      const worktree = worktreeFor(entry);
      if (worktree) {
        const branch = String(worktree.branch || '未知分支');
        const status = String(worktree.status || '未知状态');
        return `${task}（Worktree：${branch} · ${status}）`;
      }
      if (entry?.run?.worktree_path) return `${task}（Worktree：已绑定）`;
      return `${task}（Worktree：未绑定）`;
    });
    const blockedLabels = blocked.map((entry) => {
      const task = taskLabel(entry?.task_id);
      const reason = String(entry?.reason || '未知原因');
      return `${task}（${reason}）`;
    });
    const parts = [`已调度 ${dispatched.length} 个任务`];
    if (dispatchedDetails.length) parts.push(`已调度：${dispatchedDetails.join('、')}`);
    parts.push(`阻塞 ${blocked.length} 个任务`);
    if (blockedLabels.length) parts.push(`阻塞：${blockedLabels.join('、')}`);
    return {
      dispatchedCount: dispatched.length,
      blockedCount: blocked.length,
      dispatchedLabels,
      dispatchedDetails,
      worktreeErrorCount: worktreeErrorLabels.length,
      worktreeErrorLabels,
      blockedLabels,
      text: parts.join(' · '),
    };
  }

  function buildSoulTemplate(role) {
    const key = String(role || '').trim().toLowerCase();
    return SOUL_TEMPLATES[key] || '';
  }

  function nonNegativeInteger(value) {
    const number = Number(value);
    return Number.isFinite(number) ? Math.max(0, Math.floor(number)) : 0;
  }

  function worktreeDiffTotals(diff) {
    const files = Array.isArray(diff?.files) ? diff.files : [];
    return files.reduce((totals, file) => ({
      fileCount: totals.fileCount + 1,
      insertions: totals.insertions + nonNegativeInteger(file?.insertions),
      deletions: totals.deletions + nonNegativeInteger(file?.deletions),
    }), { fileCount: 0, insertions: 0, deletions: 0 });
  }

  function formatWorktreeDiffFileStats(file) {
    return `+${nonNegativeInteger(file?.insertions)} / -${nonNegativeInteger(file?.deletions)}`;
  }

  function formatWorktreeDiffSummary(diff) {
    const totals = worktreeDiffTotals(diff);
    const branch = String(diff?.branch || '未知分支');
    const dirty = diff?.dirty ? '有未提交修改' : '干净';
    return `${branch} · ${dirty} · ${totals.fileCount} 个文件 · +${totals.insertions} / -${totals.deletions}`;
  }

  function formatWorktreeDiffTruncation(diff) {
    if (!diff?.truncated) return '';
    return `已截断，已展示 ${nonNegativeInteger(diff.bytes)} / ${nonNegativeInteger(diff.max_bytes)} 字节。`;
  }

  function clearWorktreeDiffState(previous = {}) {
    return {
      ...previous,
      diffHostId: null,
      diffProjectId: null,
      diffWorktreeId: null,
      diffData: null,
      diffLoading: false,
      diffError: '',
      diffRequest: nonNegativeInteger(previous.diffRequest) + 1,
    };
  }

  function clearBotMemoryState(previous = {}) {
    return {
      ...previous,
      botMemoryHostId: null,
      botMemoryProjectId: null,
      selectedBotId: null,
      botMemoryPanelOpen: false,
      botMemoryLoading: false,
      botMemoryError: '',
      botMemoryConflict: false,
      botMemoryRequest: nonNegativeInteger(previous.botMemoryRequest) + 1,
      botSoulMarkdown: '',
      botSoulVersion: null,
      botMemoryMarkdown: '',
      botMemoryVersion: null,
      botMemoryNotes: [],
      botMemoryNotesLoading: false,
      botMemoryNotesError: '',
      botMemorySearch: '',
      botMemorySearchHits: [],
      botMemorySearchLoading: false,
      botMemorySearchError: '',
      botMemorySearchRequest: nonNegativeInteger(previous.botMemorySearchRequest) + 1,
      botMemoryNoteTopic: '',
      botMemoryNoteContent: '',
      botMemoryNoteVersion: null,
      botMemoryNoteExists: false,
      botMemoryNoteLoading: false,
      botMemoryNoteError: '',
      botMemoryNoteRequest: nonNegativeInteger(previous.botMemoryNoteRequest) + 1,
    };
  }

  function clearProjectMessagesState(previous = {}) {
    return {
      ...previous,
      projectMessagesHostId: null,
      projectMessagesProjectId: null,
      projectMessages: [],
      projectMessagesFilterTaskId: '',
      projectMessagesLoading: false,
      projectMessagesError: '',
      projectMessagesRequest: nonNegativeInteger(previous.projectMessagesRequest) + 1,
      taskDependencies: {},
      taskDependenciesLoading: {},
      taskDependenciesErrors: {},
      taskDependenciesRequestIds: {},
      taskDependenciesRequest: nonNegativeInteger(previous.taskDependenciesRequest) + 1,
      scheduleResult: null,
      scheduleError: '',
      scheduleLoading: false,
      scheduleRequest: nonNegativeInteger(previous.scheduleRequest) + 1,
      projectPolicySaving: false,
      projectPolicyRequest: nonNegativeInteger(previous.projectPolicyRequest) + 1,
      taskFilterStatus: 'all',
      taskFilterQuery: '',
      taskFilterBotId: '',
    };
  }

  function formatBotMemorySearchHit(hit = {}) {
    const source = hit?.source;
    const noteTopic = source?.note?.topic || source?.Note?.topic || '';
    const sourceLabel = noteTopic ? `笔记 · ${String(noteTopic)}` : '主记忆';
    const lineNumber = nonNegativeInteger(hit?.line_number ?? hit?.lineNumber);
    const snippet = String(hit?.snippet || '');
    return {
      source: noteTopic ? 'note' : 'main_memory',
      topic: noteTopic ? String(noteTopic) : '',
      sourceLabel,
      lineNumber,
      snippet,
      label: `${sourceLabel} · 第 ${lineNumber} 行`,
    };
  }

  function formatBotMemorySearchResults(response) {
    const hits = Array.isArray(response?.hits) ? response.hits : Array.isArray(response) ? response : [];
    return hits.map(formatBotMemorySearchHit);
  }

  function formatBotMemoryNoteSummary(note = {}) {
    const content = String(note?.content || '');
    const preview = content.split(/\r?\n/).map((line) => line.trim()).find(Boolean) || '空笔记';
    return {
      topic: String(note?.topic || ''),
      preview: preview.slice(0, 160),
      summary: preview.slice(0, 160),
      version: Number.isFinite(Number(note?.version)) ? Number(note.version) : 0,
      sizeBytes: nonNegativeInteger(note?.size_bytes ?? note?.sizeBytes),
    };
  }

  function formatBotMemoryNotesSummary(response) {
    const notes = Array.isArray(response?.notes) ? response.notes : Array.isArray(response) ? response : [];
    return notes.map(formatBotMemoryNoteSummary);
  }

  function clearHostScopedState(previous = {}, hostId = null) {
    return {
      ...clearProjectMessagesState(clearBotMemoryState(clearWorktreeDiffState(previous))),
      activeHostId: hostId || previous.activeHostId || null,
      activeProjectId: null,
      data: null,
      hello: null,
      adapterProbe: null,
      adapterProbeHostId: null,
      eventCursor: 0,
      eventHostId: null,
      chatRunId: null,
      chatMessageIds: new Set(),
      chatSourceSequences: new Set(),
      chatHistoryCursor: null,
      chatHistoryHasMore: false,
      chatUnreadCount: 0,
      launchWarnings: [],
      launchWarningRunId: null,
      launchWizardRunId: null,
      launchWizardModel: '',
      launchWizardCommandOverride: '',
      launchWizardAutoAttachMcp: false,
      launchWizardReadiness: null,
      launchWizardResult: null,
      launchWizardError: '',
      launchWizardSubmitting: false,
      filesPath: '',
      filesProjectId: null,
      filesEntries: [],
      activeFilePath: null,
      activeFileHash: null,
      selectedFilePaths: new Set(),
      projectTools: [],
      toolsProjectId: null,
      toolsHostId: null,
      toolsLoading: false,
      toolsError: '',
      toolsRequest: nonNegativeInteger(previous.toolsRequest) + 1,
      mergeEvaluations: {},
      mergeEvaluationLoading: {},
      mergePolicySelections: {},
      mergeEvaluationRequest: nonNegativeInteger(previous.mergeEvaluationRequest) + 1,
      mcpConfig: null,
      mcpConfigHostId: null,
      mcpConfigProjectId: null,
      mcpConfigRunId: null,
      mcpConfigLoading: false,
      mcpConfigError: '',
      mcpConfigRequest: nonNegativeInteger(previous.mcpConfigRequest) + 1,
      commandPaletteOpen: false,
      commandPaletteQuery: '',
      commandPaletteSelected: 0,
      commandPaletteItems: [],
      taskRetryPending: false,
      noticeLockUntil: 0,
    };
  }

  function extractLaunchWarnings(response) {
    const value = response?.launch_warnings ?? response?.run?.launch_warnings;
    const warnings = Array.isArray(value) ? value : value ? [value] : [];
    return warnings
      .map((warning) => (typeof warning === 'string' ? warning : warning?.message || warning?.detail || ''))
      .map((warning) => String(warning).trim())
      .filter(Boolean);
  }

  function normalizeStringList(values) {
    const list = Array.isArray(values) ? values : values ? [values] : [];
    return [...new Set(list.map((value) => String(value ?? '').trim()).filter(Boolean))];
  }

  /**
   * Normalize the small set of launch wizard options that can be sent to the
   * start-agent and restart endpoints. Scope values are display-only inputs.
   */
  function normalizeLaunchWizardOptions(options = {}) {
    const value = options && typeof options === 'object' ? options : {};
    const model = String(value.model ?? '').trim();
    const commandOverride = String(value.command_override ?? value.commandOverride ?? '').trim();
    return {
      model,
      commandOverride,
      autoAttachMcp: value.auto_attach_mcp === true || value.autoAttachMcp === true,
      grantedScopes: normalizeStringList(value.grantedScopes ?? value.scopes),
      requiredScopes: normalizeStringList(value.requiredScopes),
    };
  }

  /**
   * Build an additive launch request. auto_attach_mcp is always present so the
   * security-sensitive opt-in remains explicit, including its false default.
   */
  function buildLaunchRequest(options = {}) {
    const normalized = normalizeLaunchWizardOptions(options);
    return {
      command_override: normalized.commandOverride || null,
      args: [],
      task_prompt: null,
      model: normalized.model || null,
      auto_attach_mcp: normalized.autoAttachMcp,
    };
  }

  function formatLaunchWizardScopeSummary(scopes, requiredScopes = []) {
    const granted = normalizeStringList(scopes);
    const required = normalizeStringList(requiredScopes);
    const grantedLabel = granted.length ? granted.join(', ') : '未读取';
    const requiredLabel = required.length ? required.join(', ') : 'project:read（MCP 默认）';
    return `当前 Host scope：${grantedLabel} · MCP 需要：${requiredLabel}`;
  }

  /**
   * Assess safe, local launch facts. The server remains authoritative and may
   * return additional launch warnings after the process is started.
   */
  function assessLaunchReadiness({
    run = null,
    bot = null,
    adapter = null,
    model = '',
    autoAttachMcp = false,
    commandOverride = '',
    grantedScopes = null,
    requiredScopes = [],
  } = {}) {
    const warnings = [];
    const errors = [];
    const normalized = normalizeLaunchWizardOptions({
      model,
      autoAttachMcp,
      commandOverride,
      grantedScopes,
      requiredScopes,
    });
    const launchableStatuses = new Set(['queued', 'completed', 'failed', 'cancelled']);
    if (!run) errors.push('请选择一个 Run。');
    else if (!launchableStatuses.has(String(run.status || '').toLowerCase())) {
      errors.push(`Run 当前状态为 ${String(run.status || '未知')}，暂时不能启动。`);
    }
    if (!bot) errors.push('Run 缺少关联 Bot。');
    if (run && bot && run.bot_id && bot.id && run.bot_id !== bot.id) {
      errors.push('Run 与所选 Bot 不匹配。');
    }

    const adapterStatus = String(adapter?.status || '').trim().toLowerCase();
    const hasAdapterReport = Boolean(adapter && (adapterStatus || adapter.kind));
    if (!hasAdapterReport) {
      warnings.push('尚未完成当前 Host 的适配器探测，启动结果仍以 Host 返回为准。');
    } else if (adapterStatus === 'available_unverified') {
      warnings.push('适配器可用，但版本尚未验证。');
    } else if (adapterStatus === 'missing_command_override' && normalized.commandOverride) {
      warnings.push('已填写命令覆盖，Host 将按本次向导参数探测自定义适配器。');
    } else if (adapterStatus && adapterStatus !== 'available') {
      errors.push(adapter?.diagnostic || adapter?.installHint || `适配器状态为 ${adapterStatus}。`);
    }
    if (adapter?.capabilities?.supports_pty === false || adapter?.supportsPty === false) {
      errors.push('当前适配器不支持交互式 PTY，无法安全启动对话。');
    }
    if (adapter?.capabilities?.requires_command_override && !normalized.commandOverride) {
      errors.push('当前适配器需要填写命令覆盖。');
    }
    if (normalized.model && adapter?.capabilities?.supports_model_flag === false) {
      warnings.push('当前适配器没有原生 model 参数，Host 会通过受控环境变量传递选择。');
    }

    if (normalized.autoAttachMcp) {
      const required = normalized.requiredScopes.length ? normalized.requiredScopes : ['project:read'];
      if (Array.isArray(grantedScopes)) {
        const missing = required.filter((scope) => !normalized.grantedScopes.includes(scope));
        if (missing.length) errors.push(`MCP 所需 scope 未授予：${missing.join(', ')}`);
      } else {
        warnings.push('无法确认当前凭据的 scope，MCP 仅会挂载 Host 允许的项目服务。');
      }
    }

    const status = errors.length ? 'blocked' : warnings.length ? 'ready_with_warnings' : 'ready';
    return {
      status,
      ready: errors.length === 0,
      isReady: errors.length === 0,
      warnings,
      errors,
      blocking: errors,
      model: normalized.model,
      autoAttachMcp: normalized.autoAttachMcp,
      scopeSummary: formatLaunchWizardScopeSummary(normalized.grantedScopes, normalized.requiredScopes),
    };
  }

  function formatLaunchWizardResult(response = {}, action = 'start') {
    const warnings = extractLaunchWarnings(response);
    const run = response?.run && typeof response.run === 'object' ? response.run : null;
    const processId = String(response?.process_id ?? response?.processId ?? '').trim();
    return {
      ok: true,
      action: action === 'restart' ? 'restart' : 'start',
      status: String(run?.status || 'starting'),
      label: action === 'restart' ? 'Run 已重启' : 'Run 已启动',
      processId,
      run,
      warnings,
    };
  }

  function clearLaunchWizardState(previous = {}) {
    return {
      ...previous,
      launchWizardRunId: null,
      launchWizardModel: '',
      launchWizardCommandOverride: '',
      launchWizardAutoAttachMcp: false,
      launchWizardReadiness: null,
      launchWizardResult: null,
      launchWizardError: '',
      launchWizardSubmitting: false,
    };
  }

  function formatEventReason(event) {
    const reason = String(event?.payload?.reason || '').trim();
    if (!reason) return '';
    return reason === 'host_restarted'
      ? 'Host 重启恢复（reason: host_restarted）'
      : `reason: ${reason}`;
  }

  return {
    DEFAULT_LIMIT,
    MAX_LIMIT,
    TASK_STATUS_FILTERS,
    MERGE_POLICY_LABELS,
    MERGE_DECISION_LABELS,
    ADAPTER_DEFINITIONS,
    ADAPTER_STATUS_LABELS,
    buildMessageQuery,
    applyMessagePage,
    unreadLabel,
    preserveScrollAfterPrepend,
    adapterStatusLabel,
    formatMergePolicy,
    normalizeMergePolicy,
    resolveEffectiveMergePolicy,
    formatEffectiveMergePolicy,
    formatMergeDecision,
    formatMergeEvaluation,
    formatProjectToolsSummary,
    formatToolsSummary,
    normalizeRunMcpConfig,
    formatRunMcpCommand,
    formatMcpCommand: formatRunMcpCommand,
    runMcpScopes,
    formatRunMcpScopeSummary,
    formatRunMcpJson,
    commandPaletteScore,
    filterCommandPaletteItems,
    filterCommandPalette: filterCommandPaletteItems,
    formatAdapterProbe,
    filterProjectMessages,
    taskStatusFilter,
    taskStatusGroup,
    taskStatusFilterCounts,
    taskStatusCounts: taskStatusFilterCounts,
    filterTasks,
    filterProjectTasks: filterTasks,
    parseBotMentionSegments,
    parseMentions: parseBotMentionSegments,
    formatProjectMessageTime,
    formatProjectMessage,
    formatScheduleResultSummary,
    buildSoulTemplate,
    soulTemplateForRole: buildSoulTemplate,
    SOUL_TEMPLATES,
    worktreeDiffTotals,
    formatWorktreeDiffFileStats,
    formatWorktreeDiffSummary,
    formatWorktreeDiffTruncation,
    // Short aliases keep the pure formatting helpers convenient for callers.
    formatDiffFileStats: formatWorktreeDiffFileStats,
    formatDiffSummary: formatWorktreeDiffSummary,
    formatDiffTruncation: formatWorktreeDiffTruncation,
    clearWorktreeDiffState,
    clearBotMemoryState,
    clearProjectMessagesState,
    clearHostScopedState,
    formatBotMemorySearchHit,
    formatBotMemorySearchResults,
    formatBotMemoryNoteSummary,
    formatBotMemoryNotesSummary,
    extractLaunchWarnings,
    normalizeLaunchWizardOptions,
    buildLaunchRequest,
    formatLaunchWizardScopeSummary,
    assessLaunchReadiness,
    formatLaunchWizardResult,
    clearLaunchWizardState,
    formatEventReason,
  };
});
